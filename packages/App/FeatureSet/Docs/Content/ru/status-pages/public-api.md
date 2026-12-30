# Публичный API

Каждая страница статуса отвечает на небольшой набор JSON-адресов только для чтения: её обзор, сводку, время работы, инциденты, эпизоды, события обслуживания и объявления. Это те же адреса, которые загружает сама страница статуса, поэтому они возвращают ровно то, что видит посетитель, а публичной странице API-ключ не нужен. Используйте их, чтобы показывать свой статус в собственном приложении, чат-боте или на настенном экране.

:::cards
- [Адреса](#адреса): По одному адресу на всё, что показывает страница.
- [Чтение обзора](#чтение-обзора): Вся страница одним запросом — с curl, Node.js и Python.
- [Чтение сводки](#чтение-сводки): Статус каждого ресурса и то, что сейчас на обслуживании.
- [Время работы за период](#время-работы-за-период): Время работы по ресурсам и группам, до 90 дней.
- [Ошибки](#ошибки): Что означает каждый код статуса.
:::

## Как обрабатывается запрос

Каждый запрос указывает страницу статуса по её ID или по одному из её собственных доменов. OneUptime находит страницу, применяет те же правила доступа, что и к посетителю, и отвечает в формате JSON.

```mermaid title="Как обрабатывается запрос к API страницы статуса"
flowchart TB
    R["Запрос с ID<br/>или доменом<br/>страницы статуса"] --> F{"Корректный ID<br/>или проверенный<br/>домен?"}
    F -->|"Да"| A{"Страница<br/>в архиве?"}
    F -->|"Нет"| E404["404: Status Page<br/>not found"]
    A -->|"Нет"| IP{"Список<br/>разрешённых IP<br/>пропускает клиента?"}
    A -->|"Да"| E404
    IP -->|"Да"| P{"Страница<br/>публичная?"}
    IP -->|"Нет"| E403["403: IP-адрес<br/>заблокирован"]
    P -->|"Нет"| S{"Вход выполнен, пароль<br/>или API-ключ?"}
    P -->|"Да"| OK["200 с JSON"]
    S -->|"Да"| OK
    S -->|"Нет"| E401["401: не<br/>аутентифицирован"]
```

Приватная страница отвечает браузеру, который вошёл на неё или разблокировал её паролем, либо серверному запросу с API-ключом проекта в заголовке `ApiKey`. См. [Ограничение доступа к странице](/docs/status-pages/index#ограничение-доступа-к-странице).

Корректный по форме ID, которому не соответствует ни одна страница статуса, проходит тот же путь, что и приватная страница, и получает ответ `401`. Если публичная страница отвечает `401`, проверьте ID.

### Чтение приватной страницы статуса с API-ключом

Серверные интеграции и прокси бэкенда могут читать приватную страницу статуса, отправляя API-ключ проекта в заголовке `ApiKey`. Ключ должен принадлежать проекту этой страницы статуса и иметь разрешение читать страницы статуса (например, **Зритель страниц статуса**, **Зритель**, **Участник проекта**, **Администратор проекта**, **Владелец проекта** или **Read Project Status Page**), с учётом всех разрешающих и блокирующих правил ключа, ограниченных метками. См. [Справочник API OneUptime](/docs/api-reference/api-reference).

```bash
curl -H "ApiKey: $ONEUPTIME_API_KEY" \
  https://oneuptime.com/status-page-api/summary/YOUR_STATUS_PAGE_ID
```

Храните API-ключ на сервере и никогда не встраивайте API-ключ проекта в клиентский код браузера. Ответы приватных страниц статуса всегда содержат `Cache-Control: no-store`.

## Перед началом

- **ID страницы статуса.** Откройте страницу в панели управления (**Страницы статуса → Все страницы статуса**, затем нужная страница). Карточка **Сведения о странице статуса** на её странице **Обзор** показывает **ID страницы статуса**.
- **Базовый URL.** Все адреса ниже находятся под `/status-page-api`:

| Где работает страница | Базовый URL |
| ------------------- | -------- |
| OneUptime Cloud | `https://oneuptime.com/status-page-api` |
| Собственная установка OneUptime | `https://<your-oneuptime-host>/status-page-api` |
| Собственный домен страницы | `https://status.example.com/status-page-api` |

Там, где в пути ниже стоит `{statusPageIdOrDomain}`, можно передать ID страницы или один из её проверенных собственных доменов, например `status.example.com`. Адрес времени работы принимает только ID, а на домен отвечает `401`.

## Адреса

| Адрес | Методы | Возвращает |
| -------- | ------- | ------- |
| `/overview/{statusPageIdOrDomain}` | `GET`, `POST` | Всё, что показывает обзор: общий статус, ресурсы и группы, активные инциденты и эпизоды, плановое обслуживание, текущие объявления и данные для полос времени работы. |
| `/summary/{statusPageIdOrDomain}` | `GET`, `POST` | Страница вкратце: её общий статус, статус каждого ресурса и затрагивают ли его идущие работы, активные инциденты, а также идущее и предстоящее плановое обслуживание. |
| `/uptime/{statusPageId}` | `POST` | Процент времени работы по каждому ресурсу и группе за период. |
| `/incidents/{statusPageIdOrDomain}` | `GET`, `POST` | Инциденты, которые показывает страница, с их публичными заметками и сменами состояний. |
| `/incidents/{statusPageIdOrDomain}/{incidentId}` | `GET`, `POST` | Один инцидент. |
| `/episodes/{statusPageIdOrDomain}` | `GET`, `POST` | Эпизоды инцидентов, которые показывает страница. |
| `/episodes/{statusPageIdOrDomain}/{episodeId}` | `GET`, `POST` | Один эпизод. |
| `/scheduled-maintenance-events/{statusPageIdOrDomain}` | `GET`, `POST` | События обслуживания, которые показывает страница, с их публичными заметками и сменами состояний. |
| `/scheduled-maintenance-events/{statusPageIdOrDomain}/{scheduledMaintenanceId}` | `GET`, `POST` | Одно событие обслуживания. |
| `/announcements/{statusPageIdOrDomain}` | `GET`, `POST` | Объявления, которые показывает страница. |
| `/announcements/{statusPageIdOrDomain}/{announcementId}` | `GET`, `POST` | Одно объявление. |

Адреса следуют собственным настройкам страницы в карточке **Что показывает ваша страница статуса** (см. [Выбор того, что показывается на странице](/docs/status-pages/index#выбор-того-что-показывается-на-странице)):

- Отключённый список отклоняет свой адрес, например с сообщением `Incidents are not enabled on this status page.`
- Каждый список охватывает столько дней назад, сколько указано в его настройке **Показывать за последние … дн.** (по умолчанию 14). Список инцидентов дополнительно включает все ещё не решённые инциденты, список эпизодов — все ещё не решённые эпизоды, а список планового обслуживания — все события, которые ещё впереди или идут сейчас.
- По ID инцидент, эпизод, событие или объявление возвращается независимо от давности, поэтому ссылка на старую запись продолжает работать. Запись, которую страница не показывает вовсе, например инцидент на мониторе, которого нет на странице, возвращается пустым списком, как и эпизод, который приватен или скрыт на страницах статуса. Эпизод, ни одного инцидента которого нет на странице, получает `404`.

**Какие инциденты возвращает страница.** Адрес инцидентов возвращает инциденты на мониторах страницы, кроме ограниченных другими страницами статуса, и кроме всех инцидентов, не ограниченных этой страницей, если страница показывает только ограниченные ею инциденты (см. [Отдельная страница статуса для каждой аудитории](/docs/status-pages/one-status-page-per-audience)). То, какими страницами ограничен инцидент, в ответ никогда не попадает.

**Как страница выводит свои инциденты.** Обзор и списки инцидентов и эпизодов называют режим страницы в `incidentListMode`: `GroupedByEpisode`, `Separate`, `IncidentsOnly`, `EpisodesOnly` или `None` в обзоре страницы, которая не показывает ни того, ни другого. Пока страница показывает и инциденты, и эпизоды, а **Показывать связанные инциденты в эпизодах** включено, каждый эпизод в `episodes` и `activeEpisodes` содержит `incidents`: те его инциденты, которые показывает страница, сначала новые, каждый со своими `_id`, `title`, `declaredAt`, `incidentSeverity`, `currentIncidentState` и `monitors`. Инцидент, запрошенный по ID, тогда содержит `partOfEpisodes`: каждый эпизод, в который он входит, с его `_id` и `title`. При группировке по эпизодам, когда **Показывать инциденты, сгруппированные по эпизодам** включён, страница рисует эпизод одной карточкой и не показывает его инциденты среди карточек инцидентов, а эпизод, у которого нет ни одного такого инцидента, в списки не попадает; `incidents` и `activeIncidents` по-прежнему содержат все инциденты, которые показывает страница, так что клиент, не учитывающий эпизоды, ни одного не пропустит. Везде, где инцидент или эпизод называет свои `monitors`, это только мониторы самой страницы. Когда параметр **Показывать связанные инциденты в эпизодах** выключен, поле `incidents` опускается (названия отдельных инцидентов в эпизоде не передаются); при включённом **Показывать инциденты, сгруппированные по эпизодам** каждый эпизод вместо этого содержит `incidentIds`, чтобы клиенты по-прежнему могли сворачивать эти инциденты в карточку эпизода.

## Чтение обзора

Обзор — это один запрос на всю страницу. Это те же данные, которые рисует страница статуса, и им не больше 15 секунд.

Дни полос времени работы — это дни по UTC, если вы не укажете часовой пояс: добавьте `?timezone=Asia/Shanghai` к `GET` или отправьте `{"timezone": "Asia/Shanghai"}` в теле `POST`, и `uptimeDailyAggregate` и `monitorGroupUptimeDailyAggregate` будут разбиты на дни этого пояса, как страница статуса запрашивает для каждого посетителя. Неизвестный серверу пояс считается UTC, и оба в своём `timezone` сообщают, в каком поясе они разбиты. На странице с [часами обслуживания](/docs/status-pages/resources-and-groups#процент-аптайма-и-графики-истории) это всегда дни в часовом поясе часов обслуживания.

`monitorStatusTimelines` содержит смены статуса мониторов страницы за период полос времени работы, сначала самые новые, не больше 10 000: на странице, чьи мониторы то и дело меняют статус, это большая часть ответа. Страница статуса ничего по ним не рисует и запрашивает обзор без них, и вы тоже можете: добавьте `?monitorStatusTimelines=false` к `GET` или отправьте `{"monitorStatusTimelines": false}` в теле `POST`. Полосы и проценты времени работы читаются из `uptimeDailyAggregate`, `monitorGroupUptimeDailyAggregate` и `monitorGroupMergedDowntime`, которые сервер измеряет по каждой смене статуса.

:::tabs
@tab curl
```bash
curl https://oneuptime.com/status-page-api/overview/YOUR_STATUS_PAGE_ID
```
@tab Node.js
```javascript title="status.mjs"
// Node.js 18 or later: fetch is built in. Run with `node status.mjs`.
const statusPageId = "YOUR_STATUS_PAGE_ID";

const response = await fetch(
  `https://oneuptime.com/status-page-api/overview/${statusPageId}`,
);
const body = await response.json();

if (!response.ok) {
  throw new Error(`${response.status}: ${body.error}`);
}

console.log(body.overallStatus?.name); // "Operational"
```
@tab Python
```python title="status.py"
# Python 3, standard library only. Run with `python3 status.py`.
import json
import urllib.request

STATUS_PAGE_ID = "YOUR_STATUS_PAGE_ID"
url = f"https://oneuptime.com/status-page-api/overview/{STATUS_PAGE_ID}"

with urllib.request.urlopen(url, timeout=10) as response:
    overview = json.load(response)

print((overview.get("overallStatus") or {}).get("name"))  # Operational
```
:::

Общий статус — это худший текущий статус среди мониторов и групп мониторов на странице, то есть статус с наивысшим приоритетом. Ресурсы, которые страница показывает как **Не отслеживается** (они перечислены в `notMonitoredResourceIds`), не учитываются. Статус монитора выглядит так:

```json
{
  "_id": "cc80b385-4190-42a3-ae8b-9b391e90d79f",
  "name": "Operational",
  "color": { "_type": "Color", "value": "#2ab57d" },
  "isOperationalState": true,
  "priority": 1
}
```

### Что возвращает обзор

| Ключ | Что содержит |
| --- | ------------- |
| `overallStatus` | Общий статус страницы — статус монитора, как выше. Страница, на которой ничего нет, получает статус проекта с низшим приоритетом, а страница, все ресурсы которой показаны как **Не отслеживается**, получает `null`. |
| `statusPage` | Публичные настройки страницы: заголовок, описание, оформление и то, что она показывает. На странице с [часами обслуживания](/docs/status-pages/resources-and-groups#процент-аптайма-и-графики-истории) также `serviceHours` и `serviceHoursTimezone`, а `serviceHoursExceptHolidays` — когда праздники исключены. |
| `statusPageResources` | Каждый ресурс: отображаемое имя, описание, группа, монитор или группа мониторов и параметры отображения. |
| `resourceGroups` | Группы, с `parentStatusPageGroupId` для вложенных групп. |
| `monitorStatuses` | Все статусы мониторов проекта, от низшего приоритета к высшему. |
| `monitorGroupCurrentStatuses`, `monitorsInGroup` | Текущий статус каждой группы мониторов на странице и мониторы в ней. |
| `notMonitoredResourceIds` | ID ресурсов, которые страница показывает как **Не отслеживается**: монитор с выключенным мониторингом или группа мониторов, у всех мониторов которой он выключен. В этот список входят и ресурсы из `notMonitoredYetResourceIds`. Они не определяют никакой статус, а у такой группы нет записи в `monitorGroupCurrentStatuses`. |
| `notMonitoredYetResourceIds` | ID ресурсов, которые страница показывает как **Ещё не отслеживается**: монитор, который ещё ничто не проверило и который всё ещё в рабочем статусе, с которого начинает каждый монитор, или группа мониторов, ни один монитор которой ещё не был проверен. |
| `uptimeDailyAggregate`, `monitorGroupUptimeDailyAggregate`, `monitorGroupMergedDowntime`, `statusPageHistoryChartBarColorRules` | Данные, по которым рисуются полосы времени работы, и правила цвета полос на странице. На странице с часами обслуживания каждый день говорит в `serviceSeconds`, сколько его секунд они охватывают: `0` в закрытый день. |
| `monitorStatusTimelines` | Смены статуса мониторов страницы за период полос времени работы, сначала самые новые, не больше 10 000. Не входят в обзор, запрошенный без них. |
| `activeIncidents`, `incidentPublicNotes`, `incidentStateTimelines`, `incidentStates` | Нерешённые инциденты, которые показывает страница, их публичные заметки и смены состояний, а также состояния инцидентов проекта. |
| `timelineIncidents` | Инциденты в окне полос времени работы, включая решённые, — для всплывающих подсказок полос. |
| `timelineEpisodes` | На странице, которая показывает эпизоды, но не инциденты — или группирует инциденты по эпизодам с выключенным **Показывать связанные инциденты в эпизодах** — то, что подсказки и дневные диалоги полос доступности выводят вместо сгруппированных инцидентов: каждый эпизод за инцидентом в окне полос, содержащий только `declaredAt` и `monitors` страницы для каждого из его инцидентов, которые страница показала бы отдельно. Пусто на всех остальных страницах. |
| `activeEpisodes`, `episodePublicNotes`, `episodeStateTimelines` | То же самое для эпизодов инцидентов. Каждый эпизод содержит `monitors` — мониторы страницы, затронутые его показанными инцидентами, а пока страница показывает и инциденты — `incidents` (или `incidentIds` при группировке с выключенным **Показывать связанные инциденты в эпизодах**). |
| `incidentListMode` | Как страница выводит свои инциденты и эпизоды: `GroupedByEpisode`, `Separate`, `IncidentsOnly`, `EpisodesOnly` или `None`. |
| `scheduledMaintenanceEvents`, `scheduledMaintenanceEventsPublicNotes`, `scheduledMaintenanceStateTimelines`, `scheduledMaintenanceStates` | События обслуживания, которые ещё впереди или идут сейчас, их публичные заметки и смены состояний. |
| `timelineScheduledMaintenanceEvents` | Уже начавшиеся события обслуживания в окне полос времени работы, идущие сейчас или прошедшие, — для всплывающих подсказок полос и диалогового окна каждого дня: те, что показывает страница и что затрагивают один из её мониторов, каждое только с мониторами страницы. |
| `activeAnnouncements` | Объявления, которые показываются сейчас: уже начались и ещё не закончились. |

## Чтение сводки

Сводка — это обзор, урезанный до того, что инструмент мониторинга спрашивает у страницы: статус каждого ресурса и затрагивает ли его идущее событие обслуживания. Она остаётся небольшой, сколько бы истории ни показывала страница, и именно её читает [монитор внешней страницы статуса](/docs/monitor/external-status-page-monitor#страницы-статуса-oneuptime) другого OneUptime. Она берётся из того же кэша, что и обзор, после тех же правил доступа.

```bash
curl https://oneuptime.com/status-page-api/summary/YOUR_STATUS_PAGE_ID
```

Ответ:

```json
{
  "overallStatus": {
    "name": "Operational",
    "color": "#2ab57d",
    "isOperational": true
  },
  "resources": [
    {
      "id": "cfffa3c3-fdf3-4cd7-9585-d6d408a14663",
      "name": "Checkout API",
      "groupName": "Core / APIs",
      "currentStatus": {
        "name": "Operational",
        "color": "#2ab57d",
        "isOperational": true
      },
      "isMonitored": true,
      "isUnderMaintenance": true
    }
  ],
  "activeIncidents": [],
  "ongoingScheduledMaintenance": [
    {
      "id": "6a1e2a3b-0f4c-4d5e-8f60-718293a4b5c6",
      "title": "Database upgrade",
      "startsAt": "2026-10-25T02:00:00.000Z",
      "endsAt": "2026-10-25T04:00:00.000Z",
      "state": "Ongoing",
      "affectedResourceIds": ["cfffa3c3-fdf3-4cd7-9585-d6d408a14663"]
    }
  ],
  "upcomingScheduledMaintenance": []
}
```

| Ключ | Что в сводке |
| --- | -------------- |
| `overallStatus` | Общий статус страницы, как его показывает её баннер: `name`, `color` и `isOperational`. `null`, когда все ресурсы страницы показаны как **Не отслеживается**. |
| `resources` | Каждый ресурс, который показывает страница, в её порядке: его `name` на странице, его `groupName` с группами над ним, его `currentStatus`, `isMonitored` и `isUnderMaintenance`. |
| `activeIncidents` | Нерешённые инциденты, которые показывает страница, каждый с `affectedResourceIds` затронутых ресурсов. На странице, которая показывает эпизоды, но не инциденты, — её активные эпизоды, которые её обзор показывает как активные инциденты. |
| `ongoingScheduledMaintenance`, `upcomingScheduledMaintenance` | Идущие и ещё предстоящие события обслуживания, каждое со своими `affectedResourceIds`. |

`currentStatus` ресурса равен `null`, когда страница его не показывает, а также когда `isMonitored` равен `false`: ресурс никто не проверяет, потому что мониторинг его монитора выключен или выключен у всех мониторов его группы мониторов, и страница показывает его как **Не отслеживается**, или его ещё ничто не проверило, и страница показывает его как **Ещё не отслеживается**. `isUnderMaintenance` равен `true`, пока идущее событие называет один из мониторов ресурса или монитор в его группе мониторов, каким бы ни был статус этих мониторов.

## Время работы за период

`POST /uptime/{statusPageId}` возвращает время работы каждого ресурса и группы на странице между двумя датами. Обе даты необязательны:

| Поле | По умолчанию | Примечания |
| ----- | ------- | ----- |
| `startDate` | 14 дней назад | Дата и время в формате ISO 8601. |
| `endDate` | Сейчас | Не может быть раньше `startDate`. Период может охватывать не больше 90 дней. |

:::tabs
@tab curl
```bash
curl -X POST https://oneuptime.com/status-page-api/uptime/YOUR_STATUS_PAGE_ID \
  -H "Content-Type: application/json" \
  -d '{"startDate": "2026-09-01T00:00:00Z", "endDate": "2026-09-30T23:59:59Z"}'
```
@tab Node.js
```javascript title="uptime.mjs"
// Node.js 18 or later. Run with `node uptime.mjs`.
const statusPageId = "YOUR_STATUS_PAGE_ID";

const response = await fetch(
  `https://oneuptime.com/status-page-api/uptime/${statusPageId}`,
  {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({
      startDate: "2026-09-01T00:00:00Z",
      endDate: "2026-09-30T23:59:59Z",
    }),
  },
);
const uptime = await response.json();

for (const group of uptime.groupUptimes) {
  console.log(group.statusPageGroupName, group.uptimePercent);
}
```
@tab Python
```python title="uptime.py"
# Python 3, standard library only. Run with `python3 uptime.py`.
import json
import urllib.request

STATUS_PAGE_ID = "YOUR_STATUS_PAGE_ID"

request = urllib.request.Request(
    f"https://oneuptime.com/status-page-api/uptime/{STATUS_PAGE_ID}",
    data=json.dumps(
        {"startDate": "2026-09-01T00:00:00Z", "endDate": "2026-09-30T23:59:59Z"}
    ).encode(),
    headers={"Content-Type": "application/json"},
    method="POST",
)

with urllib.request.urlopen(request, timeout=10) as response:
    uptime = json.load(response)

for group in uptime["groupUptimes"]:
    print(group["statusPageGroupName"], group["uptimePercent"])
```
:::

Ответ:

```json
{
  "statusPageResourceUptimes": [
    {
      "statusPageResourceId": {
        "_type": "ObjectID",
        "value": "cfffa3c3-fdf3-4cd7-9585-d6d408a14663"
      },
      "uptimePercent": 99.98,
      "statusPageResourceName": "Checkout API",
      "currentStatus": {
        "_id": "cc80b385-4190-42a3-ae8b-9b391e90d79f",
        "name": "Operational",
        "color": { "_type": "Color", "value": "#2ab57d" },
        "isOperationalState": true,
        "priority": 1
      },
      "isMonitored": true
    }
  ],
  "groupUptimes": [
    {
      "statusPageGroupId": {
        "_type": "ObjectID",
        "value": "df7632c4-c5c0-453c-88bf-9ee3d68d45f2"
      },
      "parentStatusPageGroupId": null,
      "uptimePercent": 99.98,
      "statusPageResourceUptimes": [
        {
          "statusPageResourceId": {
            "_type": "ObjectID",
            "value": "8175534f-aa77-456c-ad5b-b8e7b85876aa"
          },
          "uptimePercent": 99.98,
          "statusPageResourceName": "Web app",
          "currentStatus": {
            "_id": "cc80b385-4190-42a3-ae8b-9b391e90d79f",
            "name": "Operational",
            "color": { "_type": "Color", "value": "#2ab57d" },
            "isOperationalState": true,
            "priority": 1
          },
          "isMonitored": true
        }
      ],
      "statusPageGroupName": "Web",
      "currentStatus": {
        "_id": "cc80b385-4190-42a3-ae8b-9b391e90d79f",
        "name": "Operational",
        "color": { "_type": "Color", "value": "#2ab57d" },
        "isOperationalState": true,
        "priority": 1
      },
      "isMonitored": true
    }
  ],
  "startDate": "2026-09-01T00:00:00.000Z",
  "endDate": "2026-09-30T23:59:59.000Z"
}
```

| Ключ | Что содержит |
| --- | ------------- |
| `statusPageResourceUptimes` | Ресурсы вне групп — те, что посетители видят вверху страницы. |
| `groupUptimes` | По одной записи на группу. `uptimePercent` и `currentStatus` группы охватывают все ресурсы под ней, включая вложенные группы; её `statusPageResourceUptimes` перечисляет только ресурсы, лежащие прямо в ней. Восстановите дерево по `parentStatusPageGroupId`. |
| `uptimePercent` | Округлён до точности, заданной у ресурса или группы. `null`, если ресурс или группа не показывает процент времени работы. |
| `currentStatus` | `null`, если ресурс или группа не показывает текущий статус. |
| `isMonitored` | `false`, когда страница показывает ресурс как **Не отслеживается**, а у группы — когда так показан каждый ресурс под ней. Тогда его `currentStatus` равен `null`. |

Время считается простоем, когда статус монитора входит в статусы страницы из настройки **Считается простоем**. На странице с часами обслуживания учитывается только время в них, а ответ называет их теми же ключами, что и `statusPage` в обзоре.

## Инциденты, эпизоды, обслуживание и объявления

Каждый из этих адресов, и списки, и отдельные записи, отвечает и на `GET`, и на `POST`.

:::tabs
@tab curl
```bash
# The incidents the page lists
curl https://oneuptime.com/status-page-api/incidents/YOUR_STATUS_PAGE_ID

# One maintenance event
curl https://oneuptime.com/status-page-api/scheduled-maintenance-events/YOUR_STATUS_PAGE_ID/EVENT_ID
```
@tab Node.js
```javascript title="incidents.mjs"
// Node.js 18 or later. Run with `node incidents.mjs`.
const statusPageId = "YOUR_STATUS_PAGE_ID";

const response = await fetch(
  `https://oneuptime.com/status-page-api/incidents/${statusPageId}`,
);
const { incidents } = await response.json();

for (const incident of incidents) {
  console.log(incident.title, incident.currentIncidentState?.name);
}
```
@tab Python
```python title="incidents.py"
# Python 3, standard library only. Run with `python3 incidents.py`.
import json
import urllib.request

STATUS_PAGE_ID = "YOUR_STATUS_PAGE_ID"
url = f"https://oneuptime.com/status-page-api/incidents/{STATUS_PAGE_ID}"

with urllib.request.urlopen(url, timeout=10) as response:
    incidents = json.load(response)["incidents"]

for incident in incidents:
    print(incident["title"], (incident.get("currentIncidentState") or {}).get("name"))
```
:::

| Адрес | Ключи в ответе |
| -------- | -------------------- |
| Инциденты | `incidents`, `incidentPublicNotes`, `incidentStateTimelines`, `incidentStates`, `statusPageResources`, `monitorsInGroup`, `incidentListMode` |
| Эпизоды | `episodes`, `episodePublicNotes`, `episodeStateTimelines`, `incidentStates`, `statusPageResources`, `monitorsInGroup`, `incidentListMode` |
| События обслуживания | `scheduledMaintenanceEvents`, `scheduledMaintenanceEventsPublicNotes`, `scheduledMaintenanceStateTimelines`, `scheduledMaintenanceStates`, `statusPageResources`, `monitorsInGroup` |
| Объявления | `announcements`, `statusPageResources`, `monitorsInGroup` |

Запрос одной записи отвечает теми же ключами, в которых лежит эта одна запись.

## Ошибки

Ошибка возвращает код статуса и JSON, в котором указана причина:

```json
{ "error": "You can only get uptime for 90 days. Please select a date range within 90 days." }
```

| Статус | Когда |
| ------ | ---- |
| `400` | Запрос просит то, чего страница не показывает, например отключённый список, период времени работы длиннее 90 дней либо заканчивается раньше, чем начинается, или заголовок `ApiKey` недействителен, истёк или отключён. |
| `401` | Страница приватная, а у запроса нет ни сессии с выполненным входом, ни пароля, ни заголовка `ApiKey` для неё. Корректный по форме ID, которому не соответствует ни одна страница статуса, тоже получает `401`. |
| `402` | Заголовок `ApiKey` принадлежит проекту, тариф которого не включает API-ключи. |
| `403` | Список разрешённых IP страницы не содержит адрес клиента. |
| `404` | ID некорректен по форме, не подошёл ни один проверенный собственный домен, страница в архиве или заголовок `ApiKey` принадлежит другому проекту. Эпизод, ни одного инцидента которого нет на странице, тоже получает `404`. |
| `422` | Заголовок `ApiKey` принадлежит проекту страницы, но не имеет разрешения читать эту страницу статуса (или его исключают разрешения, ограниченные метками, либо блокирующее правило). |

## Другие способы читать страницу статуса

- **RSS.** Каждая страница статуса отдаёт `/rss` — ленту своих инцидентов и эпизодов, объявлений и событий обслуживания, и у каждого элемента та же дата, что и на странице, а инциденты выводятся так же, как на ней. См. [Встраиваемый значок и RSS-лента](/docs/status-pages/index#встраиваемый-значок-и-rss-лента).
- **llms.txt.** Рядом с `/rss` каждая страница статуса отдаёт `/llms.txt`, который направляет ИИ-агентов к RSS-ленте и к JSON обзора.
- **MCP.** ИИ-агенты могут читать страницу через MCP-сервер OneUptime по адресу `https://oneuptime.com/mcp`, без API-ключа, передавая ID или домен страницы как `statusPageIdOrDomain`. По умолчанию это включено; отключите переключателем **Включить MCP-сервер** в **Расширенный → Общий доступ и отчеты** (на вкладке **MCP**) бокового меню страницы. См. [Сервер MCP](/docs/ai/mcp-server).
- **REST API.** Чтобы создавать или изменять страницы статуса, ресурсы, подписчиков и объявления, используйте [API OneUptime](/docs/api-reference/api-reference) с API-ключом.

## Что дальше

:::cards
- [Обзор страниц статуса](/docs/status-pages/index): Что показывает страница статуса и кто может её видеть.
- [Ресурсы и группы страницы статуса](/docs/status-pages/resources-and-groups): Ресурсы и группы, которые возвращают эти адреса.
- [Отдельная страница статуса для каждой аудитории](/docs/status-pages/one-status-page-per-audience): Почему одна страница показывает инцидент, которого нет на другой.
- [Оформление и домены страницы статуса](/docs/status-pages/branding-and-domains): Размещайте страницу и эти адреса на своём домене.
:::
