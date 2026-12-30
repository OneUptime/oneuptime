# Установка в изолированной сети

Установите OneUptime в кластер Kubernetes, у которого нет маршрута в интернет, или на отдельный сервер с [Docker Compose](#docker-compose). Вы переносите в изолированную сеть образы выпуска и его подписанный Helm-чарт, направляете чарт на собственный реестр и активируете Enterprise Edition без подключения к сети. Образы и чарт те же, что и у любой другой установки: отдельной редакции для изолированных сетей нет.

:::cards
- [Перенос выпуска](#перенос-выпуска): Один скрипт сохраняет все образы и чарт и загружает их в ваш реестр.
- [Установка из вашего реестра](#установка-из-вашего-реестра): Значения, которые направляют чарт внутрь изолированной сети.
- [Активация Enterprise Edition без подключения к сети](#активация-enterprise-edition-без-подключения-к-сети): Подписанный токен, который проверяется внутри установки.
- [Что всё ещё выходит наружу](#что-всё-ещё-выходит-наружу): Все оставшиеся соединения и чем их заменить.
- [Docker Compose](#docker-compose): Установка и обновление одного сервера из пакета или из собственного реестра.
:::

## Перед началом

- **Подключённая машина** с доступом к интернету, на которой есть [Helm 3](https://helm.sh/docs/intro/install/) и один из инструментов `crane`, `skopeo` или `docker` для копирования образов.
- **Реестр внутри изолированной сети**, из которого ваш кластер скачивает образы, и секрет Kubernetes для скачивания образов из него (pull secret), если реестр требует учётные данные.
- **Машина внутри изолированной сети** с доступом к этому реестру, с тем же инструментом для образов, а также с `helm` и `kubectl` для кластера.

## Перенос выпуска

:::steps
### Скачайте скрипт

На подключённой машине скачайте скрипт, который отдаёт каждая установка OneUptime, в том числе OneUptime Cloud:

```bash
curl -fsSL https://oneuptime.com/install/air-gapped -o air-gap.sh
```

### Посмотрите, что запускает выпуск

```bash
bash air-gap.sh images --version 14.0.102
```

Он скачивает чарт выпуска и выводит все образы, которые тот запускает: собственные образы OneUptime, а также образы PostgreSQL, ClickHouse и Valkey, которые разворачивает чарт. Добавьте `--values values.yaml`, чтобы в список попали и образы всего, что включают ваши значения, например PgBouncer, vLLM или операторы баз данных, и `--edition enterprise` для Enterprise Edition.

### Проверьте подписи

Пока Sigstore ещё доступен, проверьте, что каждый образ и чарт — именно те, что опубликовал OneUptime: см. [Безопасность цепочки поставок](/docs/self-hosted/supply-chain-security).

### Сохраните пакет

```bash
bash air-gap.sh save --version 14.0.102 --values values.yaml
```

Он создаёт папку `oneuptime-air-gap-14.0.102`: каждый образ в виде файла, чарт с его подписью, `diagnose.sh`, который проверяет установку, когда она заработает, и `SHA256SUMS` — контрольную сумму каждого файла. Он сохраняет образы `linux/amd64`; для кластера на Arm добавьте `--platform linux/arm64`.

### Перенесите папку

Скопируйте всю папку в изолированную сеть тем способом, который допускает ваша сеть. Ничему в ней не нужен интернет на той стороне.

### Отправьте пакет в свой реестр

На машине внутри изолированной сети:

```bash
bash air-gap.sh push --bundle oneuptime-air-gap-14.0.102 --registry registry.example.com
```

Сначала он сверяет каждый файл с `SHA256SUMS` и останавливается, ничего не отправив, если какой-то файл отличается. Затем он отправляет каждый образ в ваш реестр с тем же именем и тегом и выводит значения, которые направляют на него чарт. Добавьте `--insecure`, если `crane` или `skopeo` должны обращаться к реестру с сертификатом, которому они не доверяют.
:::

## Установка из вашего реестра

Эти значения одной настройкой, `global.imageRegistry`, переносят все образы в ваш реестр и отключают каждое соединение, которое OneUptime устанавливает сам:

```yaml title="values.yaml"
global:
  imageRegistry: registry.example.com
image:
  tag: "14.0.102"
imagePullSecrets:
  - name: internal-registry
updateCheck:
  disabled: true
instanceCheckIn:
  disabled: true
dnsConfig:
  nameservers: []
probes:
  one:
    allowPrivateNetworkMonitors: true
    internetAccessCheckEnabled: false
webhooks:
  allowPrivateNetwork: true
```

| Настройка | Что она делает |
| --- | --- |
| `global.imageRegistry` | Берёт образы OneUptime (среди них образ Runner-а, который запускают и задания kubectl из чарта), а также образы PostgreSQL, ClickHouse, Valkey, PgBouncer и vLLM из вашего реестра под именами, которые использовал `air-gap.sh push`. |
| `image.tag` | Закрепляет выпуск, который вы перенесли. |
| `imagePullSecrets` | Передаёт каждому поду, который запускает чарт, секрет для скачивания образов из вашего реестра. |
| `updateCheck.disabled` | Отключает ежедневную проверку новых выпусков и бюллетеней безопасности через API GitHub. См. [Проверки обновлений и безопасности](/docs/self-hosted/update-checks). |
| `instanceCheckIn.disabled` | Отключает ежедневное обращение к `oneuptime.com` и предложение в форме регистрации получать оттуда письма о выпусках. |
| `dnsConfig.nameservers` | Убирает публичные резолверы, к которым зонды обращаются как к запасным, чтобы каждый DNS-запрос оставался в вашем собственном DNS. |
| `probes.one.internetAccessCheckEnabled` | Зонд больше не спрашивает у известных сайтов, таких как `google.com`, есть ли у него ещё доступ в интернет: он сообщает о каждой неудачной проверке как есть. На [пользовательском зонде](/docs/probe/custom-probe) внутри изолированной сети задайте `PROBE_INTERNET_ACCESS_CHECK_ENABLED=false`. |
| `probes.one.allowPrivateNetworkMonitors`, `webhooks.allowPrivateNetwork` | Разрешает мониторам и вебхукам обращаться к частным адресам, а внутри изолированной сети частный каждый адрес. См. [Доступ к частной сети](/docs/self-hosted/private-network-access). |

Для Enterprise Edition добавьте `type: enterprise-edition` в раздел `image`. Затем установите OneUptime из чарта в пакете:

```bash
helm install oneuptime oneuptime-air-gap-14.0.102/chart/oneuptime-14.0.102.tgz \
  --namespace oneuptime --create-namespace -f values.yaml
```

> [!NOTE]
> `global.imageRegistry` оставляет как есть образ, имя которого уже включает реестр, например `ghcr.io/cloudnative-pg/postgresql` от CloudNativePG. `air-gap.sh push` перечисляет такие образы: задайте значение, которое называет каждый из них, например `postgresOperator.cnpg.imageName`, равным его копии в вашем реестре. Операторы, которые может установить чарт (KEDA, CloudNativePG и оператор ClickHouse от Altinity), берут реестр из собственных значений.

## Активация Enterprise Edition без подключения к сети

Установка Enterprise Edition без маршрута наружу активируется подписанным лицензионным токеном вместо лицензионного ключа. Главный администратор смотрит **ID экземпляра** в **Admin Dashboard > Настройки > Лицензия**, и OneUptime выпускает токен для этого экземпляра. Установка проверяет токен по ключам подписи, встроенным в выпуск, и никогда не обращается к OneUptime. См. [Активация без подключения к сети](/docs/self-hosted/enterprise#активация-без-подключения-к-сети-изолированные-установки).

## Обновление

Обновления проходят тем же путём. Сохраните пакет следующего выпуска с помощью `air-gap.sh save --version`, перенесите его, отправьте в реестр, измените `image.tag` и прочитайте примечания к этому выпуску в разделе [Обновление](/docs/installation/upgrading), прежде чем выполнять `helm upgrade` с новым чартом. Чарт выполняет миграции базы данных в отдельном задании внутри вашего кластера.

## Docker Compose

Сервер, на котором OneUptime работает с [Docker Compose](/docs/installation/docker-compose), получает каждый выпуск в собственном пакете: все образы, которые запускают его compose-файлы, включая образы баз данных и резервного копирования, и файлы выпуска, которые запускают `npm start` и `npm run update`. Тот же скрипт сохраняет пакет на подключённой машине и загружает его на сервере. На подключённой машине ему нужны git и инструмент для образов, а не Helm; серверу нужно то же, что и любой установке Docker Compose: Docker с Docker Compose, git и Node.js.

:::steps
### Сохраните выпуск

На подключённой машине:

```bash
bash air-gap.sh save --compose --version 14.0.102
```

Он создаёт папку `oneuptime-air-gap-14.0.102`: каждый образ в виде файла, файлы выпуска в виде git-репозитория, в котором есть только этот выпуск, и `SHA256SUMS`. Добавьте `--edition enterprise` для Enterprise Edition и `--platform linux/arm64` для сервера на Arm. `--source` берёт файлы выпуска из вашей собственной копии репозитория OneUptime, а не с GitHub.

### Перенесите его

Скопируйте всю папку на сервер тем способом, который допускает ваша сеть.

### Установите его

На сервере:

```bash
bash air-gap.sh load --bundle oneuptime-air-gap-14.0.102 --install oneuptime
```

Сначала он сверяет каждый файл с `SHA256SUMS` и останавливается, ничего не изменив, если какой-то файл отличается. Затем он загружает каждый образ в Docker под именем, под которым его запускают compose-файлы, извлекает файлы выпуска в новую папку `oneuptime` и записывает в неё `config.env`, где `APP_TAG` указывает на этот выпуск. Задайте там `HOST` и настройки ниже, затем запустите OneUptime: `cd oneuptime && npm start`.
:::

Эти настройки в `config.env` отключают каждое соединение, которое OneUptime устанавливает сам, как это делают значения чарта выше:

```bash title="config.env"
DISABLE_UPDATE_CHECK=true
DISABLE_INSTANCE_CHECK_IN=true
GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false
PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true
ALLOW_PRIVATE_NETWORK_WEBHOOKS=true
```

Оставшиеся соединения перечислены в разделе [Что всё ещё выходит наружу](#что-всё-ещё-выходит-наружу). Их настройки тоже находятся в `config.env`: `DISABLE_MCP_OAUTH_CLIENT_ID_METADATA_DOCUMENTS=true` для входа через MCP, `GLOBAL_PROBE_1_CERTIFICATE_REVOCATION_CHECK_ENABLED=false` для проверок отзыва сертификатов и `CLAMAV_PRIVATE_MIRROR`, `CLAMAV_DISABLE_FRESHCLAM=true` или `CLAMAV_HOST` для ClamAV.

### Обновление из пакета

Сохраните следующий выпуск тем же способом, перенесите его папку и выполните в папке установки:

```bash
ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.103 npm run update
```

Прежде чем что-либо менять, `npm run update` сверяет каждый файл пакета с `SHA256SUMS` и проверяет, что пакет содержит редакцию, на которой работает эта установка, для процессора этого сервера. Затем он берёт файлы выпуска из пакета, а не с GitHub, и проходит проверки, которые выполняет каждое обновление: защиту от перескока через мажорную версию, резервное копирование и проверку места на диске. Он загружает образы в Docker до того, как переключает файлы, пропускает `docker compose pull`, устанавливает `APP_TAG` на этот выпуск и запускает его. Сначала прочитайте примечания к выпуску в разделе [Обновление](/docs/installation/upgrading) и переходите на одну мажорную версию за раз, с отдельным пакетом для каждой. `npm run rollback` возвращается назад тем же способом, из пакета того выпуска, к которому возвращается: `ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.102 npm run rollback`.

Если `npm run update` не может связаться с GitHub и пакета у него нет, он сообщает об этом и о том, как обновиться из пакета, и ничего не меняет.

### Использование собственного реестра

Чтобы вместо этого скачивать образы из реестра внутри изолированной сети, отправьте в него пакет, как и для чарта:

```bash
bash air-gap.sh push --bundle oneuptime-air-gap-14.0.102 --registry registry.example.com
```

Затем задайте `IMAGE_REGISTRY` в `config.env` равным адресу реестра так, как его выводит `push`:

```bash title="config.env"
IMAGE_REGISTRY=registry.example.com
```

Тогда Docker Compose скачивает из него каждый образ, в том числе образы баз данных, под именами, которые им даёт Docker Hub, например `registry.example.com/oneuptime/app:14.0.102` и `registry.example.com/postgres:15`. `backup.sh`, `restore.sh` и копирование резервных копий за пределы сервера тоже берут свои образы оттуда. Реестр с путём, например `registry.example.com:5000/oneuptime`, работает так же. Если значение пустое, образы скачиваются с Docker Hub.

Файлы выпуска по-прежнему приходят в его пакете: `ONEUPTIME_UPDATE_BUNDLE=<folder> npm run update` берёт их оттуда и загружает его образы тоже под именами вашего реестра, так что ничего не скачивается. Если `origin` установки — зеркало репозитория OneUptime внутри изолированной сети, `npm run update` берёт файлы из зеркала и скачивает образы из вашего реестра, как только вы отправите туда выпуск.

## Что всё ещё выходит наружу

С приведёнными выше значениями OneUptime сам не устанавливает ни одного соединения за пределы вашей сети. Остальное выходит наружу, только когда кто-то это настраивает или использует:

| Соединение | Когда | Внутри изолированной сети |
| --- | --- | --- |
| Push-уведомления мобильного приложения | Кто-то входит в мобильное приложение OneUptime на этом сервере: push-уведомления идут через push-ретранслятор OneUptime на `oneuptime.com` или через Expo с вашим собственным токеном. | Вместо этого вызывайте людей по электронной почте, через вебхук или через чат-сервер в вашей сети. См. [Push-уведомления](/docs/self-hosted/push-notifications). For air-gapped mobile alerting without APNs/FCM, you can also publish directly to an internal MQTT broker using Enterprise [Custom Notification Channels](/docs/self-hosted/custom-notification-channels#mqtt-broker-transport). Pair it with the auditable, zero-GMS pure-Kotlin [Android MQTT On-Call Companion template](https://github.com/OneUptime/oneuptime/tree/{{RELEASE_GIT_REF}}/Examples/android-mqtt-oncall-companion) for MDM-managed Android alerting. |
| Проверки DNSSEC в DNS-мониторах | DNS-монитор без собственного DNS-сервера проверяет DNSSEC через `8.8.8.8`. | Укажите каждому DNS-монитору ваш собственный DNS-сервер. |
| Мониторы доменов | Они читают регистрационные данные с RDAP-серверов реестров доменов, которые находят через IANA. | Не используйте мониторы доменов. |
| Проверки отзыва сертификатов | Для монитора адреса `https` зонд спрашивает издателя сертификата по адресу, указанному в сертификате, не отозвал ли он его. | Оставьте их для сертификатов вашего собственного центра сертификации, который отвечает внутри изолированной сети. Для сертификатов публичного центра задайте `probes.one.certificateRevocationCheckEnabled: false`: иначе зонд ждёт несколько секунд ответа от каждого издателя, до которого не может достучаться. |
| Вход через MCP | Метаданные MCP-клиента, который указывает их адресом, читаются по этому адресу. | Задайте `mcpOAuth.disableClientIdMetadataDocuments: true`. |
| Сертификаты | Установка заказывает у Let's Encrypt сертификат для собственного адреса, когда вы включаете `ssl.provision`, и для собственного домена страницы статуса, для которого сертификат не загружен. | Обслуживайте собственный адрес установки своим сертификатом из `ssl.certificate.existingSecret` (см. [Использование собственного сертификата](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#use-your-own-certificate)) и загрузите сертификат для домена каждой страницы статуса. Чтобы доверять внутренним УЦ PKI в OneUptime, для резервных копий и холодного хранилища ClickHouse S3/Ceph/MinIO, а также в SIP Voice Gateway без отключения проверки TLS, задайте `ssl.trustedCaBundle` в Helm или `TRUSTED_CA_CERTIFICATES_FILE` в Docker Compose. |
| Проверка на вредоносные программы | С `clamav.enabled` ClamAV из чарта при запуске скачивает свои сигнатуры с `database.clamav.net` и поддерживает их в актуальном состоянии. | Point `clamav.privateMirror` at an internal CVD signature mirror (with `ssl.trustedCaBundle` for internal-CA HTTPS mirrors), set `clamav.disableFreshclam: true` with preloaded signatures in `clamav.existingSignaturesPvc`, or run a ClamAV daemon of your own and set `clamav.host` to its address. On Docker Compose, set `CLAMAV_PRIVATE_MIRROR` or `CLAMAV_DISABLE_FRESHCLAM=true`. |
| Интеграции | Электронная почта, SMS и звонки, Slack и Microsoft Teams, облачные модели ИИ: каждая — только после того, как вы её настроите. | Используйте собственный почтовый сервер, [шлюз SMS и звонков](/docs/self-hosted/sms-and-call-gateway) и [модель, которую вы запускаете сами](/docs/ai/llm-provider). |

В разделе [Соединения за пределы вашей сети](/docs/self-hosted/architecture#соединения-за-пределы-вашей-сети) перечислены все соединения, которые устанавливает самостоятельно размещённая установка, и страница о каждом из них.

## Устранение неполадок

:::details push останавливается с ошибкой "does not match SHA256SUMS"
Файл изменился при переносе. Скопируйте папку ещё раз: `push` ничего не отправляет, пока не совпадут все файлы. `load` и `npm run update` останавливаются так же, прежде чем загрузить образ или изменить файл.
:::

:::details Поды остаются в состоянии ImagePullBackOff
Проверьте, что `imagePullSecrets` указывает секрет, который есть в пространстве имён релиза, и что `kubectl describe pod` показывает образ из вашего реестра. Образ, который всё ещё указывает другой реестр, — один из тех, что `global.imageRegistry` оставляет как есть: см. примечание в разделе [Установка из вашего реестра](#установка-из-вашего-реестра).
:::

:::details Что-то другое не работает
Запустите `diagnose.sh` из пакета на компьютере, где `kubectl` имеет доступ к кластеру: `bash oneuptime-air-gap-14.0.102/diagnose.sh --namespace oneuptime`. Он проверяет поды, базы данных и адрес, который открывают люди, и говорит, что нужно исправить. См. [Проверьте установку](/docs/installation/kubernetes#проверьте-установку).
:::

## Дальнейшие шаги

:::cards
- [Безопасность цепочки поставок](/docs/self-hosted/supply-chain-security): Проверьте каждый образ и чарт до переноса.
- [Руководство по усилению защиты](/docs/self-hosted/hardening): Защитите установку для регулируемой сети.
- [Соответствие NIST SP 800-53](/docs/self-hosted/nist-800-53): Что покрывает OneUptime, а что остаётся за вами.
- [Редакция Enterprise](/docs/self-hosted/enterprise): Редакции, лицензирование и активация без подключения к сети.
:::
