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
- **Машина в сети, которую вы хотите отслеживать.** На ней нужны Docker, Docker Compose или Kubernetes, маршрут до сервисов, которые будет проверять зонд, и исходящий HTTPS до `ONEUPTIME_URL`. Outbound HTTPS to the internet is optional: see [When a probe loses its internet access](#when-a-probe-loses-its-internet-access).

## Установка зонда

:::steps
### Создайте зонд

Откройте **Мониторы → Настройки → Зонды** и нажмите **Создать: Зонд**. Задайте ему **Имя** и **Описание**: оба поля обязательны. В **Дополнительные поля** находятся **Логотип зонда**, **Добавлять к новым мониторам**, благодаря чему каждый новый монитор создаётся с уже выбранным этим зондом, и **Метки**.

On a self-hosted OneUptime, a master admin can create a global probe instead, which every project can use, in the Admin Dashboard under **Settings > Global Probes**. There, **Add to new monitors**, under **More fields**, starts on: new monitors start with the probe selected, except in a project that turned off **Add global probes to new monitors** on this page. To put the probe on the monitors there are already, pick **Add to Existing Monitors** in its menu, which says how many monitors that is before it adds the probe. It adds it to every monitor a probe checks, but not in those projects, and not to a monitor made for a network device, which keeps its device's probe. A monitor someone took the probe off gets it back.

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
Put the probe's key in a Secret first, so that the Deployment does not hold it:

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

Each setup starts the probe again after it crashes and after its host restarts: Docker and Docker Compose with the `unless-stopped` restart policy, which the install script sets too, and Kubernetes with its Deployment. A probe started with an older command, without `--restart`, stays stopped after a reboot: give it the policy with `docker update --restart unless-stopped oneuptime-probe`.

Each setup starts the probe from the image of the release this OneUptime runs, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`, as the install script and the command on the probe's page do, so the probe runs every check OneUptime hands it. These docs name the release of the OneUptime that serves them: on a self-hosted OneUptime, open them there, or copy the command from the probe's page.

Без сети хоста, как в Deployment для Kubernetes выше или с Docker в bridge-сети, проверки зонда покидают машину с собственного адреса хоста, которого зонд не видит из своего контейнера. `PROBE_HOST_IP_ADDRESSES` сообщает ему этот адрес, чтобы [События безопасности](/docs/telemetry/security-events) узнавали опросы, обнаружение и проверки мониторов зонда как его собственную работу. Deployment для Kubernetes задаёт её из `status.hostIPs`, где оба адреса узла с двойным стеком; в Kubernetes старше 1.29 используйте `status.hostIP`. В bridge-сети Docker укажите адрес хоста сами, например `-e PROBE_HOST_IP_ADDRESSES=192.168.1.20`.

The Kubernetes Deployment also sets `enableServiceLinks: false`. Otherwise Kubernetes gives the probe a variable for every Service in its namespace, and one called `redis`, `database` or `clickhouse` gives it a value such as `REDIS_PORT=tcp://10.96.12.7:6379` under the name of a OneUptime setting: the probe ignores it and says so in its log. With its 2Gi memory limit, the probe runs one synthetic check at a time: [Synthetic Monitor](/docs/monitor/synthetic-monitor) says what more checks at once need. Kubernetes restarts the probe when `/status/live` stops answering, and counts it ready once `/status/ready` says it has connected to OneUptime.

### Убедитесь, что он подключился

Через минуту-другую **Статус** зонда в таблице **Пользовательские зонды** показывает **Подключено**. Если там по-прежнему **Отключено**, причина есть в журнале зонда: см. [Диагностика отключённого зонда](#диагностика-отключённого-зонда).

### Поручите зонду проверку монитора

Зонд проверяет только мониторы, в которые он добавлен. Новый монитор выбирает свои зонды на шаге **Зонды и интервал** в **Создать монитор**. Для существующего монитора откройте его и перейдите в **Конфигурация → Зонды и интервал**. На странице три карточки:

- **Интервал мониторинга**: как часто каждый из зондов монитора его проверяет. Выберите интервал, и он сразу сохранится. Для синтетических мониторов, мониторов Custom Code и SSL-сертификатов предлагаются интервалы от 5 минут; монитор, у которого уже более короткий интервал или расписание, заданное через API, сохраняет его и показывает в списке.
- **Зонды**: нажмите **Добавить зонд** и выберите свой пользовательский зонд. Чтобы зонд перестал проверять этот монитор, выключите его через **Редактировать** в меню строки или удалите строку.
- **Согласие зондов**: сколько зондов монитора должны увидеть один и тот же результат, прежде чем изменится его статус; число вводится в предложение «Менять статус этого монитора, когда согласны зонды: ...». Оставьте поле пустым, чтобы учитывались все. Участвуют только включённые и подключённые зонды, поэтому число больше их количества тоже означает все. Число сохраняется, когда вы покидаете поле или нажимаете **Enter**.

У мониторов, которые зонды не проверяют (ручной, входящий запрос, входящая почта, сервер, сетевое устройство и мониторы телеметрии), страницы Зонды и интервал нет.
:::

> [!TIP]
> Зонду, который должен проверять частные адреса, например `http://10.0.0.5/health`, нужно `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true`. Зонды отклоняют частные адреса, пока вы их не разрешите: см. [Доступ к частной сети](/docs/self-hosted/private-network-access). Если вам не нужен пассивный сбор Syslog или потоков на портах хоста, задайте `PROBE_SYSLOG_RECEIVER_ENABLED=false` и `PROBE_NETFLOW_RECEIVER_ENABLED=false` (или используйте скрипт `/install/probe` вашего сервера, который отключает их по умолчанию).

## Обновите зонд

A probe runs the release of the image it was started from. To update it, start it again with the same probe ID and key from the image of the release OneUptime runs, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`. The `oneuptime/probe:release` image is always the newest release, which can be newer than a self-hosted OneUptime.

A probe of a server that follows the stable channel can run `oneuptime/probe:stable`, the newest stable release, instead: see [Release channels](/docs/installation/upgrading#release-channels).

:::tabs
@tab Docker
```bash
docker pull oneuptime/probe:{{PROBE_IMAGE_TAG}}
docker rm -f oneuptime-probe
```

Затем снова выполните команду из раздела [Запустите зонд](#запустите-зонд).
@tab Docker Compose

Set the probe's `image` in `docker-compose.yml` to `oneuptime/probe:{{PROBE_IMAGE_TAG}}`, then:

```bash
docker compose pull oneuptime-probe
docker compose up -d oneuptime-probe
```
@tab Kubernetes
```bash
kubectl set image deployment/oneuptime-probe oneuptime-probe=oneuptime/probe:{{PROBE_IMAGE_TAG}}
```

Write the same image in `oneuptime-probe.yaml`, so that applying the file again keeps it.
@tab install.sh
```bash
./oneuptime-probe/update.sh
```

`update.sh` is in the probe's folder, `./oneuptime-probe` unless you set `ONEUPTIME_PROBE_DIR`. It asks OneUptime which release it runs, starts the probe from that release's image and writes the release into the probe's `.env`. When OneUptime cannot be reached, it changes nothing and says so. For a probe installed before the install script wrote `update.sh`, run `install.sh` again with the same ID and key.

To keep the probe on OneUptime's release with nobody running `update.sh`, set `ONEUPTIME_PROBE_DAILY_UPDATE=true` when you run `install.sh`: it adds `update.sh` to the crontab of the user who runs it, once a day.
:::

Страница зонда показывает версию, на которой он работает, в разделе **Статус зонда**. Зонд старше 17.1.0 не умеет создавать коды [секрета для одноразовых кодов](/docs/monitor/monitor-secrets#вход-с-одноразовым-кодом): об этом говорит его страница, а также форма монитора, который он проверяет. То же касается зонда, слишком старого, чтобы отправить тело запроса API-монитора, которое является массивом JSON, одним значением или текстом.

A probe on a later release than OneUptime, such as one started from `oneuptime/probe:release` before a self-hosted OneUptime was upgraded to it, says so on its page too, with the image of OneUptime's release to start it from.

Когда зонд отстаёт от OneUptime на основной выпуск или больше, его владельцы получают оповещение один раз — с тем, чего ему не хватает, и ссылкой на этот раздел; зонд без владельцев оповещает Владельцев проекта. Повторно они получают оповещение, только когда он отстаёт от более позднего основного выпуска или снова отстаёт после обновления. Каждый выбирает, как узнавать об этом, в пункте **Зонд отстаёт на основной выпуск** в разделе **Настройки пользователя → Настройки уведомлений**: сначала по электронной почте. Зонд, отстающий только на дополнительные выпуски, сообщает об этом на своей странице, и никто не получает оповещения.

## Что зонд отправляет при выходе на связь

Every request the probe sends carries its ID and key, the release it runs and what it can do, and once a minute it checks in with the addresses it knows itself by and what went wrong on it since its last check-in. Nothing else about your network is sent, beyond the results of its checks and what its warnings and errors say.

| Поле | Когда отправляется | Что OneUptime с ним делает |
| --- | --- | --- |
| `probeVersion` | С каждым запросом | Хранит версию, на которой работает зонд. Его страница и **Пользовательские зонды** показывают, когда он старше OneUptime, а его владельцы получают оповещение один раз, когда он отстаёт на основной выпуск. |
| `probeCapabilities` | С каждым запросом | Даёт зонду только ту работу, которую он умеет выполнять. Проверка, которой нужен более новый зонд, завершается ошибкой с предложением обновить его. |
| `probeInterfaceAddresses` | Раз в минуту | Хранит адреса сетевых интерфейсов зонда и те, что ему передаёт `PROBE_HOST_IP_ADDRESSES`. [События безопасности](/docs/telemetry/security-events) узнают по ним собственные опросы, обнаружение и проверки мониторов зонда в ваших сетевых потоках, а список блокировки никогда их не блокирует. Адреса loopback, link-local и multicast не учитываются. |
| `recentProblems` | With a check-in, when there is something new | Keeps for 24 hours, in Valkey only, the warnings and errors the probe logged (the last 50 at most), each time it could not reach OneUptime, and the settings it printed at startup, sent once and then every hour. Keys and passwords are hidden, as in its log. Its page shows them under **Recent Problems** and **Startup Settings** to Project Owners and Project Admins. Not sent when the probe was started with `PROBE_SEND_RECENT_LOGS=false`. |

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
- **HTTP-проверки мониторов**: мониторы Website, API, Внешняя страница статуса, Custom Code, SSL-сертификатов, синтетические и доменные. Мониторы SSL-сертификатов и синтетические используют `HTTPS_PROXY_URL`, а если задана только она, то `HTTP_PROXY_URL`.
- **Не остальные проверки.** Ping, Port, DNS, SNMP и прочие проверки, которые не являются HTTP, подключаются напрямую.

A `NO_PROXY` entry is a host name (`api.internal`), a domain with a leading dot or `*.` for every name under it (`.internal.example.com`), either of them with a `:port`, an address (`10.0.0.5`, `fd00::5`), an address range (`10.0.0.0/8`, `fd00::/8`), or `*` for everything. A range matches a monitor whose URL holds an address in it, not a host name that resolves into it: list such names too. Every monitor reads the list the same way, and the probe logs a warning at startup for each entry it cannot read, which it ignores. The lowercase names `http_proxy`, `https_proxy` and `no_proxy`, and `HTTP_PROXY` and `HTTPS_PROXY`, work too.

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
| `Cannot assign requested address` | IPv6 выключен в сетевом пространстве имён зонда. Проверьте `net.ipv6.conf.all.disable_ipv6` и `net.ipv6.conf.lo.disable_ipv6`: `cat /proc/sys/net/ipv6/conf/all/disable_ipv6` внутри зонда выводит `1`, когда он выключен. При сети хоста это настройки хоста. |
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

- **Какие хосты опрашиваются:** обнаруженные хосты, у которых нет ни системного имени SNMP, ни обратного DNS-имени (PTR), и только по частным адресам (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`) или адресам NAT операторского уровня (`100.64.0.0/10`). Публичные адреса никогда не опрашиваются, а хост, чей обратный DNS-поиск с зонда вернул имя, никогда не получает запроса. Хост, чей поиск завершился ошибкой, тайм-аутом или был пропущен, когда закончилось время, отведённое на поиски, всё ещё может быть опрошен, даже если у него есть запись PTR.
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
| `PROBE_MONITOR_CHECK_TIMEOUT_IN_MS` | `900000` | Срок проверки одного монитора, после которого проверка бросается и повторяется в следующем цикле. Значение по умолчанию растёт, когда увеличен тайм-аут синтетических скриптов, чтобы скрипт никогда не обрывался. |
| `PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Тайм-аут скриптов синтетических мониторов, в миллисекундах. |
| `PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED` | `false` | Установите `true`, чтобы Chromium в синтетических мониторах запускался в собственной песочнице. Включайте, только если контейнер зонда работает с профилем seccomp, который разрешает песочницу, например профилем Playwright: без него Chromium не запустится. Пока параметр выключен, зонд при запуске пишет в журнал предупреждение. |
| `PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE` | `16` | Максимальное число запусков синтетических мониторов, ожидающих слот браузера на этом зонде, прежде чем он перестанет брать новые проверки, минимум 1. По умолчанию равно четырёхкратной синтетической параллельности зонда (не менее 4). |
| `PROBE_CUSTOM_CODE_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Тайм-аут скриптов мониторов Custom Code, в миллисекундах. |
| `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` | `false` | Установите `true`, чтобы мониторы Website, API, Внешняя страница статуса и Custom Code на этом зонде могли обращаться к частным адресам. См. [Доступ к частной сети](/docs/self-hosted/private-network-access). |
| `PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED` | `true` | Мониторы SSL-сертификат, Website и API на этом зонде спрашивают издателя сертификата, не отозвал ли он сертификат, как это делают браузеры. Установите `false`, чтобы перестать спрашивать, например на зонде без доступа к интернету. Недоступный для зонда издатель никогда не считается отзывом: зонд ждёт несколько секунд ответа от каждого респондера, до которого не может достучаться, примерно раз в 5 минут. См. [Мониторинг SSL-сертификатов](/docs/monitor/ssl-certificate-monitor). |
| `PROBE_CRL_CACHE_MAX_MB` | `64` | Память в мегабайтах, в которой этот зонд хранит списки отозванных сертификатов (CRL), минимум 1. Каждый CRL хранится до следующего обновления у издателя, но не дольше часа, а затем скачивается заново, только если он изменился. Если CRL, которые используют ваши мониторы, не помещаются, зонд скачивает некоторые из них раньше срока и записывает в журнал предупреждение не чаще раза в час. |
| `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` | `25` | Сколько сетевых устройств зонд опрашивает одновременно. Увеличьте для зонда, который опрашивает много устройств. |
| `PROBE_MAX_CONCURRENT_TRACEROUTES` | `8` | Максимальное число трассировок маршрута, которые зонд запускает одновременно после неудачных проверок сетевых мониторов, от 1 до 64. |
| `PROBE_HOLD_RESULTS_WHEN_OFFLINE` | `true` | Set to `false` to report every failed check of a public address while the probe has lost the internet access it had, instead of holding its result until the probe is back. See [When a probe loses its internet access](#when-a-probe-loses-its-internet-access). |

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
| `PROBE_INGEST_MAX_QUEUE_SIZE` | `2000` | Максимальное число неотправленных результатов в памяти зонда при занятости OneUptime, от 1 до 50000. |
| `PROBE_NETWORK_DEVICE_INGEST_BATCH_SIZE` | `25` | Максимальное число результатов опроса сетевых устройств, объединяемых зондом в один пакетный запрос к OneUptime, от 1 до 100. |
| `PROBE_NETWORK_DEVICE_INGEST_FLUSH_INTERVAL_MS` | `500` | Максимальное ожидание в миллисекундах перед отправкой неполного пакета результатов опроса сетевых устройств, от 0 до 10000. |
| `PROBE_NETWORK_DEVICE_INGEST_MAX_QUEUE_SIZE` | `1000` | Максимальное число неотправленных результатов опроса сетевых устройств в памяти зонда при занятости OneUptime, от 1 до 20000. |
| `PROBE_SEND_RECENT_LOGS` | `true` | Set to `false` to send none of the warnings and errors the probe logs, the times it could not reach OneUptime, or its startup settings with its check-ins: they stay in its own log. See [What a probe sends when it checks in](#что-зонд-отправляет-при-выходе-на-связь). |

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

Приёмник syslog пересылает не более `PROBE_SYSLOG_RATE_LIMIT_PER_MINUTE` сообщений в минуту, по умолчанию `600`. Сверх этого он всё равно пересылает сообщения, которые читает как сетевые события, — ещё столько же, отбрасывает остальные и пишет в журнал, сколько отбросил.

`PROBE_NAME` и `PROBE_DESCRIPTION` читают только зонды, которые сами регистрируются с `REGISTER_PROBE_KEY`, например зонды, которые самостоятельно размещённая установка запускает для всех проектов. Пользовательский зонд берёт своё имя и описание из панели.

## Устранение неполадок

### Диагностика отключённого зонда

Зонд помечается как `Disconnected`, когда его запросы к OneUptime перестают выполняться успешно. Журнал зонда сообщает, где застрял каждый неудавшийся запрос, так что гадать приходится редко.

Once the probe reaches OneUptime again, you can read the same on its page, without a shell on its host. **Recent Problems** says from when to when it could not reach OneUptime, how many requests failed, where they stalled and how its connectivity self-test went, and lists the warnings and errors it logged. **Startup Settings** shows the environment block it printed at startup. Both are shown to Project Owners and Project Admins, for 24 hours; a global probe's are under **OneUptime Health > Global Probes** in the Admin Dashboard. While the probe cannot reach OneUptime it can send nothing, so read its log.

:::steps
#### Прочитайте блок окружения, который выводится при запуске

Every probe prints one JSON block at boot with the OneUptime URL it is using, its request deadline, its proxy settings, the DNS resolvers it inherited, the Node/OS version, and whether TLS verification has been disabled. Its page shows it under **Startup Settings**. Include this block whenever you report a problem.

#### Найдите отчёт о сбое

Каждый неудавшийся запрос к OneUptime записывает блок с `stalledAt` и `whatThisMeans`. `stalledAt` — это фаза, которую запрос так и не прошёл:

| `stalledAt` | Что это означает |
| --- | --- |
| `SocketAssignment` | С машины ничего не ушло. Пул сокетов был переполнен, или настроенный прокси так и не установил свой туннель CONNECT. |
| `TcpConnect` | Машина отправила SYN и ничего не получила в ответ: межсетевой экран или устройство безопасности отбрасывает пакеты, или хост недоступен. |
| `TlsHandshake` | TCP подключился, TLS так и не завершился. Обычно это промежуточное устройство, проверяющее TLS. |
| `RequestSend` | Подключено, но запрос так и не был записан полностью: другая сторона перестала читать. |
| `WaitingForServerResponse` | Запрос доставлен, а сервер ничего не прислал в ответ. **Сеть зонда в порядке**: проверьте сервер OneUptime, его балансировщик нагрузки и обратный прокси. |
| `ResponseBody` | Сервер начал отвечать и застрял на полпути. |
| `Unknown` | Зонд не смог определить, где остановился запрос. Дальше читайте самопроверку подключения ниже. |

Тот же блок также сообщает `deadlineOverrunInMs`. Если срок в 45000ms занял намного больше 45000ms реального времени, был заблокирован сам процесс зонда: проверьте `probeProcess.eventLoopMaxDriftInMs` в блоке, прежде чем разбираться с сетью.

#### Прочитайте самопроверку подключения

После трёх неудач подряд зонд проверяет тот же сервер слой за слоем (DNS, затем TCP, затем TLS, затем настоящий обмен HTTP) и записывает каждый этап с его временем. Первый этап, который не прошёл, и есть ваш ответ. Если настроен прокси, зонд проверяет участок до прокси, потому что это единственный участок, который он действительно проходит. Проверка выполняется не чаще раза в пять минут.

#### Замечайте медленные запросы до того, как они станут сбоями

Запросы, которые выполняются успешно, но дольше `PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS`, записываются с их длительностью. Зонд, который начинает записывать запросы по 20 секунд, движется к превышению 45-секундного срока.
:::

На стороне сервера OneUptime запрос зонда, на который отвечают медленно, или от которого зонд отказался до отправки ответа, тоже записывается в журнал, с id зонда. Эти два журнала вместе показывают, на какой стороне соединения проблема.

### Зонд отстаёт

Зонд **Отстаёт**, когда его мониторы ждут больше минуты после своего времени проверки и поэтому проверяются реже, чем задано. Его **Статус** в таблице **Пользовательские зонды** тогда показывает, насколько он отстаёт, например на 15 минут: столько его монитор, ждущий дольше всех, прождал после своего времени проверки. Его страница в разделе **Проверки мониторов** говорит то же самое и с какого времени. О зондах, которые самостоятельно размещённый OneUptime запускает сам, тоже сообщает Состояние OneUptime в панели администратора, с указанием, насколько и с какого времени. То же касается сетевых устройств, которые он опрашивает: когда они ждут больше минуты после своего времени опроса, его **Статус** тоже показывает **Отстаёт**, а его страница показывает **Опросы сетевых устройств** с указанием, насколько и с какого времени. Устройство, ждущее своей очереди, тогда сохраняет состояние своих мониторов, а не становится недоступным, и владельцы зонда получают одно уведомление: см. [Мониторинг сетевых устройств](/docs/monitor/network-device-monitor#по-одному-устройству). Главные администраторы получают уведомление, когда глобальный зонд начинает отставать, а [мониторинг состояния зондов](/docs/monitor/probe-status-monitor) может создать оповещение, когда отстаёт один из ваших.

Зонд может отставать и потому, что OneUptime не передаёт ему его работу: App-реплики OneUptime отвечают «занято» на большинство запросов зондов на работу, и все зонды начинают отставать одновременно. Тогда его страница говорит об этом и с какого времени вместо того, что изменить в зонде. Менять в зонде ничего не нужно: он наверстает отставание, как только OneUptime снова начнёт раздавать работу. В самостоятельно размещённом OneUptime Состояние OneUptime в панели администратора называет эти App-реплики и говорит, что делать, начиная с их перезапуска. Главные администраторы получают уведомления через [Уведомления о сбоях](/docs/emails/email-providers#узнавать-когда-почта-или-зонды-перестают-работать), а каждая из этих реплик пишет в свой журнал строку `Probe alarm:`.

Зонд проверяет до `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` мониторов одновременно, 10 с настройками по умолчанию, и просит ещё, как только у него есть место. Он запрашивает свои мониторы в один и тот же момент каждой минуты, а когда обработка того, что подошло к проверке, заходит в следующую минуту, с этого момента он запрашивает их раньше в минуте, чтобы его мониторы по-прежнему проверялись каждую минуту. Он отстаёт, когда к проверке подошло больше мониторов, чем он может проверить, например когда многие их проверки идут до тайм-аута. Чтобы он наверстал:

- Обновите зонд. Старый зонд просит свои мониторы только раз в минуту, поэтому проверяет не больше `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` мониторов в минуту.
- Дайте ему проверять больше мониторов одновременно: увеличьте `PROBE_MONITORING_WORKERS`, затем перезапустите зонд. Для зондов, которые запускает самостоятельно размещённый OneUptime, это `GLOBAL_PROBE_1_MONITORING_WORKERS` в `config.env` с Docker Compose (`GLOBAL_PROBE_2_MONITORING_WORKERS` для зонда с именем из `GLOBAL_PROBE_2_NAME`) или `monitoringWorkers` зонда в значениях Helm-чарта.
- Дайте ему больше CPU и памяти или запустите ещё одну копию с тем же `PROBE_ID` и тем же `PROBE_KEY`: копии делят его мониторы между собой.

Зонд опрашивает до `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` сетевых устройств одновременно, 25 с настройками по умолчанию, и просит ещё, как только у него есть место. Он отстаёт с ними, когда к опросу подошло больше устройств, чем он может опросить, например когда многие из них не отвечают и их опросы идут до тайм-аута. Чтобы он наверстал:

- Обновите зонд. Более старый зонд просит свои устройства только раз в минуту и поэтому опрашивает не больше `NETWORK_DEVICE_POLL_FETCH_LIMIT` устройств в минуту, по умолчанию 250.
- Дайте ему опрашивать больше устройств одновременно: увеличьте `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY`, затем перезапустите зонд. Для зондов, которые запускает самостоятельно размещённый OneUptime, это `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY` в `config.env` с Docker Compose (`GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY` для зонда с именем из `GLOBAL_PROBE_2_NAME`) или `networkDevicePollConcurrency` зонда в значениях Helm-чарта.
- Дайте ему больше CPU и памяти или запустите ещё одну копию с тем же `PROBE_ID` и тем же `PROBE_KEY`: копии делят его устройства между собой.
- Перенесите часть его устройств на другой зонд.

Пока он отстаёт с устройствами, его страница показывает, сколько устройств он опрашивает в минуту, сколько ему нужно опрашивать, чтобы опрашивать каждое так часто, как задано, и какое значение `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` задать и на скольких копиях, чтобы успевать. То же сказано в уведомлении, которое получают его владельцы. Для зондов, которые самостоятельно размещённый OneUptime запускает сам, Состояние OneUptime в панели администратора показывает, что задать.

### When a probe loses its internet access

A probe that reaches the internet checks that it still does when it starts and every ten minutes: it asks google.com, facebook.com, microsoft.com, youtube.com and apple.com over HTTPS, through its proxy settings. When it reached one of them and now reaches none, it has lost its way out (a firewall or proxy change, a DNS resolver failing on its host, a NAT gateway outage), and every check of a public address fails with it. The probe then:

- logs one line saying so, and reports when and why with its check-ins: OneUptime Health in the Admin Dashboard names it, and a custom probe's page says so under **Internet Access**;
- holds the results of its failed checks of public addresses until it reaches the sites again, as OneUptime Cloud's probes do, so their monitors keep their status instead of all going down at once. A failed check asks the sites again, so holding starts with the first one. Checks of private addresses (RFC 1918, CGNAT and IPv6 unique-local addresses, single-label names, names ending in `.local` or `.internal`, and names that resolve to such addresses) are still reported, and so is every Test Monitor run.

Set `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false` to report every failed check as it is. A probe that has not reached any of these sites since it started, such as one in an air-gapped network, never holds a result: it reports every check as it always did.

When more than one probe checks the same monitors, OneUptime also names a probe that fails what the others pass: more than 80% of its checks of at least 10 monitors that another probe saw up in the last 10 minutes. OneUptime Health says so, and a custom probe's page under **Other Probes**.

### Другие проблемы

:::details Зонд останавливается сразу после запуска
Its log names what is missing: `PROBE_KEY is not set`, `Neither ONEUPTIME_URL nor PROBE_INGEST_URL is set`, or `PROBE_ID is not set`. When all three are set but the ID and key do not match a probe, OneUptime refuses them and the probe stops at once, with OneUptime's answer in its log: `No probe has this ID and key`. Copy the ID and key again with **Show ID and Key**.

When the ID is a probe's and the key is not its key, the probe's page says so too, under its connection status: when the probe was last refused, and from which address, for 24 hours.
:::

:::details The probe started while OneUptime could not be reached
It keeps trying, and connects as soon as OneUptime answers: 30 seconds after the first failure, then twice as long after each one, up to every 5 minutes. Each failure is logged with what went wrong and when the probe tries again, starting `Failed to register probe`. Until it connects, `/status/ready` answers that it is not registered yet.
:::

:::details The probe is Disconnected after its host restarted
It was started without a restart policy, so it stayed stopped. Start it with `docker start oneuptime-probe`, then give it the policy with `docker update --restart unless-stopped oneuptime-probe`, so that it starts by itself after the next restart.
:::

:::details Зонд работал, пока кто-то не сбросил его ключ
**Сбросить ключ зонда** на странице зонда создаёт новый ключ, и старый сразу перестаёт работать. Скопируйте новый ключ через **Показать ID и ключ**, задайте его в `PROBE_KEY` и перезапустите зонд.

Until then, the probe's page says so under its connection status: when the probe was last refused, from which address, and that the key it sends is the one it had before the reset.
:::

:::details A self-hosted global probe shows twice, and the old one stays Disconnected
A global probe is known by its key alone. Started with a new key, it registers as a new global probe of the same name, and every monitor stays on the old one, which stays **Disconnected**. This happens when the key is generated again, for example by the Helm chart under Argo CD or `helm template` without `gitops: argocd`. The server's log then names the new probe and says what to do. OneUptime never moves the monitors on its own: anyone with `REGISTER_PROBE_KEY` can register a probe of any name, so a name proves nothing. New monitors are no longer given a global probe that has been **Disconnected** for more than a day.

To get the monitors checked again, do one of these in the Admin Dashboard, under **Settings > Global Probes**:

- Give the probe its old key back. Pick **Show ID and Key** on the old row, set that key as the probe's `PROBE_KEY` (the probe's `key` in the Helm chart's values, or `GLOBAL_PROBE_1_KEY` in `config.env`), restart the probe, then delete the new row.
- Or pick **Move Monitors** on the old row and choose the new probe. Every monitor of the old probe, in every project, moves to it in one step. A monitor that already runs on both keeps both. Then delete the old row.

Pin the key so it does not change again: with the Helm chart, set the probe's `key` or `existingSecret`, or `gitops: argocd` (see the chart's [Argo CD and `helm template`](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs/configuration.md#argo-cd-and-helm-template)).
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
