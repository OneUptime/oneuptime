# Справочник команд

Каждая команда CLI `oneuptime` с её аргументами, параметрами и значениями по умолчанию. Добавьте `--help` к любой команде, чтобы увидеть то же самое в терминале.

:::cards
- [Глобальные параметры](#глобальные-параметры): Параметры, которые принимает каждая команда.
- [Вход и контексты](#вход-и-контексты): login и команды context.
- [Команды ресурсов](#команды-ресурсов): Операции, поля и действия каждого ресурса.
- [Другие команды](#другие-команды): deploy, dbt upload, dsym upload, data-checks apply, whoami, resources, version и help.
:::

## Команды

```mermaid title="Команды CLI oneuptime"
flowchart LR
    O["oneuptime"] --> L["login"]
    O --> C["context"]
    C --> C1["list<br/>use<br/>current<br/>delete"]
    O --> R["incident, monitor<br/>и каждый ресурс"]
    R --> R1["list<br/>get<br/>create<br/>update<br/>delete<br/>count<br/>count-by-group<br/>fields"]
    R --> R2["acknowledge<br/>resolve<br/>start<br/>end<br/>add-note"]
    O --> D["dbt"]
    D --> D1["upload"]
    O --> S["dsym"]
    S --> S1["upload"]
    O --> U["deploy<br/>whoami<br/>resources<br/>version<br/>help"]
```

## Глобальные параметры

| Параметр | Что делает | По умолчанию |
| --- | --- | --- |
| `--api-key <key>` | API-ключ для этой команды | `ONEUPTIME_API_KEY`, затем ключ контекста |
| `--url <url>` | Адрес вашего OneUptime для этой команды | `ONEUPTIME_URL`, затем URL контекста |
| `--context <name>` | Сохранённый контекст для этой команды | Текущий контекст |
| `-o, --output <format>` | `json`, `table`, `wide` или `yaml` | `table` в терминале, `json` в конвейере |
| `--json` | То же, что `-o json` | |
| `-q, --quiet` | Выводит только идентификаторы ресурсов, по одному на строку | |
| `--no-color` | Выводит без цветов | Цвета, если не задана `NO_COLOR` |
| `-V, --version` | Выводит версию CLI | |
| `-h, --help` | Показывает справку по команде | |

Параметры ставятся до или после команды: `oneuptime --context staging incident list` и `oneuptime incident list --context staging` делают одно и то же.

Каждая команда принимает `-o` и `--json`, поэтому таблицы ниже их не повторяют. Команда, чей ответ — предложение, например `delete`, выводит предложение, если только `-o json` или `--json` не запрашивает JSON: см. [Форматы вывода](/docs/cli/output-formats#json).

## Вход и контексты

### `oneuptime login`

Проверяет и сохраняет API-ключ и адрес как контекст и делает его текущим. См. [Вход](/docs/cli/authentication#вход).

```bash
oneuptime login [api-key] [instance-url] [--context-name <name>] [--api-key-stdin] [--skip-verify]
```

| Аргумент или параметр | Обязателен | Что это | По умолчанию |
| --- | --- | --- | --- |
| `[api-key]` | Нет | API-ключ вашего проекта (запрашивается, если не указан) | |
| `[instance-url]` | Нет | Адрес вашего OneUptime, например `https://oneuptime.com` | |
| `--context-name <name>` | Нет | Имя, под которым сохраняется контекст | `default` |
| `--api-key-stdin` | Нет | Прочитать API-ключ из стандартного ввода | |
| `--skip-verify` | Нет | Сохранить учетные данные без проверки в OneUptime | |

### `oneuptime context list`

Выводит сохранённые контексты; `*` отмечает текущий. API-ключи никогда не выводятся: JSON даёт для каждого контекста `name`, `apiUrl` и `isCurrent`.

```bash
oneuptime context list
```

### `oneuptime context use`

Делает сохранённый контекст текущим.

```bash
oneuptime context use <name>
```

| Аргумент | Обязателен | Что это |
| --- | --- | --- |
| `<name>` | Да | Имя сохранённого контекста |

### `oneuptime context current`

Показывает имя и URL текущего контекста и его API-ключ, скрытый, кроме первых четырёх и последних четырёх символов.

```bash
oneuptime context current
```

### `oneuptime context delete`

Удаляет сохранённый контекст. Если он был текущим, текущим становится первый оставшийся контекст.

```bash
oneuptime context delete <name>
```

| Аргумент | Обязателен | Что это |
| --- | --- | --- |
| `<name>` | Да | Имя сохранённого контекста |

## Команды ресурсов

`<resource>` — это команда вида записей из таблицы раздела [Ресурсы](#ресурсы), например `incident` или `monitor`. У ресурса те операции, которые API для него принимает, у большинства все семь, а `oneuptime <resource> --help` выводит его собственные. Примеры см. в разделе [Операции с ресурсами](/docs/cli/resource-operations).

### `oneuptime <resource> list`

Выводит записи, сначала самые новые. Метки же выводятся по названию, сначала нумерованные (`2. Team` перед `10. Owner`). Записи, порядок которых вы задаёте перетаскиванием, например состояния инцидентов, выводятся в этом порядке.

```bash
oneuptime <resource> list [--query <json>] [--limit <n>] [--skip <n>] [--sort <json>] [--fields <names>] [--all]
```

| Параметр | Что делает | По умолчанию |
| --- | --- | --- |
| `--query <json>` | Фильтр в виде JSON | Все записи, которые может читать ключ |
| `--limit <n>` | Наибольшее число возвращаемых записей, до 10 000 | `10` |
| `--skip <n>` | Сколько записей пропустить сначала | `0` |
| `--sort <json>` | Порядок в виде JSON: `{"<field>":"ASC"}` или `{"<field>":"DESC"}` | Сначала самые новые |
| `--fields <names>` | Поля для возврата через запятую; поле связанной записи — после точки, как в `currentIncidentState.name` | Все поля, которые может читать ключ |
| `--all` | Все подходящие записи, по 100 за раз, до 100 000, вместо `--limit` и `--skip`. Только записи: у телеметрии нет `--all` | |

### `oneuptime <resource> get`

Читает одну запись.

```bash
oneuptime <resource> get <id> [--fields <names>]
```

| Аргумент или параметр | Обязателен | Что это |
| --- | --- | --- |
| `<id>` | Да | ID записи, UUID |
| `--fields <names>` | Нет | Поля для возврата через запятую. По умолчанию: все поля, которые может читать ключ |

### `oneuptime <resource> create`

Создаёт запись и выводит её.

```bash
oneuptime <resource> create [--<field> <value>]... [--data <json>] [--file <path>]
```

| Параметр | Обязателен | Что это |
| --- | --- | --- |
| `--<field> <value>` | Поля, которые должно указать создание | Значение поля: `--title <text>`, `--incident-severity-id <id>`, `--labels <ids>`. `oneuptime <resource> create --help` выводит их. Только записи |
| `--data <json>` | Нет | Запись в виде JSON |
| `--file <path>` | Нет | JSON-файл с записью. Если указан вместе с `--data`, используется файл |

Флаги накладываются поверх `--data` или `--file`. У поля, которое называет человека по ID пользователя, есть и флаг, который называет его по адресу электронной почты: `--user-email` рядом с `--user-id`.

### `oneuptime <resource> update`

Изменяет указанные поля.

```bash
oneuptime <resource> update <id> [--<field> <value>]... [--data <json>] [--file <path>]
```

| Аргумент или параметр | Обязателен | Что это |
| --- | --- | --- |
| `<id>` | Да | ID записи |
| `--<field> <value>` | Нет | Изменяемое поле: `oneuptime <resource> update --help` выводит их. Только записи |
| `--data <json>` | Нет | Изменяемые поля в виде JSON |
| `--file <path>` | Нет | JSON-файл с изменяемыми полями. Если указан вместе с `--data`, используется файл |

### `oneuptime <resource> delete`

Удаляет запись. Запрашивает подтверждение в терминале и требует `--force` или `-y` в неинтерактивном режиме.

```bash
oneuptime <resource> delete <id> [--force] [-y, --yes] [--workflows-run-as <value>] [--workflows-run-as-custom-role-id <id>]
```

| Аргумент или параметр | Обязателен | Что это |
| --- | --- | --- |
| `<id>` | Да | ID записи |
| `--force` | Нет | Пропустить подтверждение (обязательно в неинтерактивном режиме) |
| `-y, --yes` | Нет | Пропустить подтверждение (псевдоним `--force`) |
| `--workflows-run-as <value>` | Нет | Только пользовательские роли: с чем будут выполняться после удаления роли рабочие процессы, которые выполняются с ней, `Default` или `CustomRole`. Роль, с которой выполняются рабочие процессы, удаляется только с этим флагом |
| `--workflows-run-as-custom-role-id <id>` | Нет | Только пользовательские роли: вместе с `--workflows-run-as CustomRole` другая пользовательская роль, с которой они будут выполняться |

### `oneuptime <resource> count`

Считает записи и выводит число.

```bash
oneuptime <resource> count [--query <json>]
```

| Параметр | Обязателен | Что это |
| --- | --- | --- |
| `--query <json>` | Нет | Фильтр в виде JSON. Без него — все записи, которые может читать ключ |

### `oneuptime <resource> count-by-group`

Считает записи по значениям от одного до трёх полей и выводит строку для каждого значения с его числом, сначала самые большие, до 1 000 строк.

```bash
oneuptime <resource> count-by-group --group-by <fields> [--query <json>]
```

| Параметр | Обязателен | Что это |
| --- | --- | --- |
| `--group-by <fields>` | Да | От одного до трёх полей через запятую, например `currentIncidentStateId`. `oneuptime <resource> count-by-group --help` выводит поля, по которым группируется ресурс |
| `--query <json>` | Нет | Фильтр в виде JSON. Без него — все записи, которые может читать ключ |

### `oneuptime <resource> fields`

Выводит поля ресурса: для чего каждое, его тип, должно ли создание его указать, и флаг, который его задаёт. Берёт их из самой CLI, без API-ключа и без запроса.

```bash
oneuptime <resource> fields
```

### `oneuptime <resource> acknowledge`

Переводит инцидент, оповещение или эпизод одного из них в состояние «подтверждён» вашего проекта, как кнопка панели управления. Запись, уже подтверждённая или находящаяся дальше, остаётся как есть.

```bash
oneuptime <resource> acknowledge <id>
```

| Аргумент | Обязателен | Что это |
| --- | --- | --- |
| `<id>` | Да | ID записи |

### `oneuptime <resource> resolve`

Переводит инцидент, оповещение или эпизод одного из них в состояние «решён» вашего проекта.

```bash
oneuptime <resource> resolve <id>
```

| Аргумент | Обязателен | Что это |
| --- | --- | --- |
| `<id>` | Да | ID записи |

### `oneuptime <resource> start`

Переводит событие обслуживания в состояние «продолжается» вашего проекта.

```bash
oneuptime <resource> start <id>
```

| Аргумент | Обязателен | Что это |
| --- | --- | --- |
| `<id>` | Да | ID события |

### `oneuptime <resource> end`

Переводит событие обслуживания в состояние «закончено» вашего проекта.

```bash
oneuptime <resource> end <id>
```

| Аргумент | Обязателен | Что это |
| --- | --- | --- |
| `<id>` | Да | ID события |

### `oneuptime <resource> add-note`

Добавляет заметку к инциденту, оповещению, эпизоду одного из них или к событию обслуживания.

```bash
oneuptime <resource> add-note <id> --note <markdown> [--public]
```

| Аргумент или параметр | Обязателен | Что это |
| --- | --- | --- |
| `<id>` | Да | ID записи |
| `--note <markdown>` | Да | Заметка в Markdown |
| `--public` | Нет | Публикует её на страницах статуса записи, где об этом узнают её подписчики. Только инциденты, их эпизоды и плановое обслуживание |

### `oneuptime <resource> breakdown`

Только `cloud-cost`. Во сколько обошлись облака за период, с разбивкой, как её делает **Облако → Расходы → Затраты**, и с предыдущим периодом рядом с каждой строкой: по сервису, региону, аккаунту, ресурсу, среде платформ приложений, приложению, значению тега или группам представления затрат. Читает так, как ключу разрешено читать затраты. См. [Отчёты и экспорт](/docs/telemetry/cloud-costs#отчёты-и-экспорт).

```bash
oneuptime <resource> breakdown [--by <dimension>] [--tag-key <key>] [--view <id>] [--period <period>] [--start-date <date>] [--end-date <date>] [--account <id...>] [--currency <code>] [--basis <basis>] [--no-compare] [--csv]
```

| Параметр | Обязателен | Что это | По умолчанию |
| --- | --- | --- | --- |
| `--by <dimension>` | Нет | По чему разбивать расходы: `service`, `region`, `account`, `resource`, `environment`, `app`, `tag` или `group` | `service` |
| `--tag-key <key>` | С `--by tag` | Тег, по значениям которого разбиваются расходы, например `team` | |
| `--view <id>` | С `--by group` | Представление затрат, по группам которого разбиваются расходы | |
| `--period <period>` | Нет | Дни для чтения: `this-month`, `last-month`, `last-week` или `last-30-days`, по календарю UTC | `this-month` |
| `--start-date <date>` | Нет | Первый день, например `2026-11-01`, вместо `--period` | |
| `--end-date <date>` | Нет | Последний день, например `2026-11-30`, вместе с `--start-date` | |
| `--account <id...>` | Нет | Только затраты этого облачного аккаунта; повторите для нескольких | Все аккаунты |
| `--currency <code>` | Нет | Валюта, например `USD` | Та, в которой выставляются счета большинству ваших аккаунтов |
| `--basis <basis>` | Нет | Основа затрат: `billed`, `amortized` или `net` | Основа проекта |
| `--no-compare` | Нет | Не показывает предыдущий период | |
| `--csv` | Нет | Выводит CSV, который даёт **Скачать CSV** на странице «Затраты» | |

### `oneuptime <resource> export`

Только `cloud-cost`. Все затраты периода файлом FOCUS 1.2 — для финансовых инструментов, которые читают FOCUS. Не более 93 дней за раз. См. [FOCUS](/docs/telemetry/cloud-costs#focus).

```bash
oneuptime <resource> export [--period <period>] [--start-date <date>] [--end-date <date>] [--account <id...>] [--file <path>]
```

| Параметр | Обязателен | Что это | По умолчанию |
| --- | --- | --- | --- |
| `--period <period>` | Нет | Дни для экспорта: `this-month`, `last-month`, `last-week` или `last-30-days` | `last-month` |
| `--start-date <date>` | Нет | Первый день, например `2026-10-01`, вместо `--period` | |
| `--end-date <date>` | Нет | Последний день, например `2026-12-31`, вместе с `--start-date` | |
| `--account <id...>` | Нет | Только затраты этого облачного аккаунта; повторите для нескольких | Все аккаунты |
| `--file <path>` | Нет | Записывает файл сюда | Стандартный вывод |

### Ресурсы

Каждый ресурс API OneUptime — это команда с теми операциями, которые API для него принимает, с `fields` и с действиями тех записей, у которых они есть:

{{CLI_RESOURCE_COMMANDS}}

CLI выпускается вместе с OneUptime, поэтому `oneuptime resources` выводит команды той версии, которую вы установили.

### Запросы к API

Каждая операция — один запрос к API с ключом в заголовке `APIKey`. `<path>` — путь ресурса в API из `oneuptime resources`: `/incident` для `incident`, `/on-call-duty-policy` для `on-call-policy`.

| Операция | Запрос | Тело |
| --- | --- | --- |
| `list` | `POST /api/<path>/get-list` | `query`, `select`, `skip`, `limit` и `sort` |
| `get` | `POST /api/<path>/<id>/get-item` | `select` |
| `create` | `POST /api/<path>` | `{"data": ...}` |
| `update` | `PUT /api/<path>/<id>/` | `{"data": ...}` |
| `delete` | `DELETE /api/<path>/<id>/` | Нет, или `miscDataProps` с `--workflows-run-as` |
| `count` | `POST /api/<path>/count` | `query` |
| `count-by-group` | `POST /api/<path>/count-by-group` | `query` и `groupBy` |

Действие читает состояния вашего проекта и запись, затем создаёт строку в хронологии состояний записи, как кнопка панели управления: `acknowledge` для инцидента создаёт `incident-state-timeline`. `add-note` создаёт `incident-internal-note`, а с `--public` — `incident-public-note`. Флаг почты сначала выводит участников команд проекта с этим адресом. Когда OneUptime отклоняет поле, которое ключ не может читать, список или чтение запрашивает снова без него.

## Другие команды

### `oneuptime deploy`

Записывает развёртывание или другое изменение из конвейера: оно отображается на графиках сервиса, и OneUptime AI читает его, когда расследует инцидент. Команда пишет с ключом приёма телеметрии, а не с API-ключом. См. [Развёртывания и изменения](/docs/telemetry/change-events).

```bash
oneuptime deploy [--service <name>] [--service-version <version>] [--previous-version <version>] [--commit <sha>] [--repository <url>] [--branch <name>] [--pull-request <number>] [--environment <name>] [--title <title>] [--description <text>] [--type <type>] [--time <time>] [--attribute <key=value...>] [--ingestion-key <key>]
```

| Параметр | Обязателен | Что это | По умолчанию |
| --- | --- | --- | --- |
| `--service <name>` | Нет | Сервис, который был развёрнут | Изменение для всего проекта |
| `--service-version <version>` | Нет | Развёрнутая версия | |
| `--previous-version <version>` | Нет | Версия, которую она заменила | |
| `--commit <sha>` | Нет | Развёрнутый коммит | |
| `--repository <url>` | Нет | Репозиторий, в котором находится коммит | |
| `--branch <name>` | Нет | Развёрнутая ветка | |
| `--pull-request <number>` | Нет | Развёрнутый pull request | |
| `--environment <name>` | Нет | Окружение, в которое выполнено развёртывание | |
| `--title <title>` | Нет | Заголовок изменения; обязателен для любого вида изменения, кроме развёртывания | `Deploy <version>` |
| `--description <text>` | Нет | Подробности изменения | |
| `--type <type>` | Нет | Вид изменения, например `config-change` или `rollback` | `deployment` |
| `--time <time>` | Нет | Когда оно произошло, например `2026-10-19T10:00:00Z` | Сейчас |
| `--attribute <key=value...>` | Нет | Дополнительные атрибуты в виде `key=value`, один или несколько | |
| `--ingestion-key <key>` | Нет | Ключ приёма телеметрии проекта | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime dbt upload`

Отправляет артефакты проекта dbt после сборки, из CI или задания dbt Cloud, в «Наблюдаемость данных». Его модели отображаются на таблицах, которые они строят, вместе с их происхождением, его тесты отображаются рядом с проверками OneUptime и могут создавать оповещения, а каждая сборка становится запуском пайплайна проекта. Команда читает `manifest.json` и `run_results.json` из целевой папки dbt, отправляет только то, что из них читает «Наблюдаемость данных», и пишет с ключом приёма телеметрии, а не с API-ключом. Страница «Документация» раздела «Наблюдаемость данных» в вашей панели управления показывает её в задании CI.

```bash
oneuptime dbt upload [--target-path <dir>] [--manifest <file>] [--run-results <file>] [--project <name>] [--ingestion-key <key>]
```

| Параметр | Обязателен | Что это | По умолчанию |
| --- | --- | --- | --- |
| `--target-path <dir>` | Нет | Папка, в которую dbt записал свои артефакты | `target` |
| `--manifest <file>` | Нет | Отправляемый манифест | `manifest.json` в целевой папке |
| `--run-results <file>` | Нет | Отправляемые результаты запуска | `run_results.json` в целевой папке |
| `--project <name>` | Нет | Имя проекта dbt, нужно, только когда манифест не отправляется | Проект из манифеста |
| `--ingestion-key <key>` | Нет | Ключ приёма телеметрии проекта | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime dsym upload`

Отправляет dSYM приложения iOS после сборки, из CI или фазы сборки Xcode, чтобы кадры его сбоев и зависаний в разделе **Исключения** назывались по своим функциям и группировались по ним от одного релиза к следующему. Команда читает каждый dSYM на вашем компьютере: пакет `.dSYM`, папку с ними, например папку `dSYMs` архива, zip-архив с ними в том виде, в каком их выдаёт App Store Connect, или файл DWARF из dSYM. Она отправляет только UUID, архитектуру и имена функций каждого двоичного файла и пишет с ключом приёма телеметрии, а не с API-ключом. Двоичный файл, из которого удалены его функции, пропускается с предупреждением. Когда OneUptime занят и просит подождать, команда ждёт столько, сколько её просят, но не больше минуты, и отправляет их снова; после пятой попытки она завершается с ошибкой. См. [Загружайте файлы dSYM](/docs/rum/mobile-setup#загружайте-файлы-dsym).

```bash
oneuptime dsym upload <paths...> [--app <name>] [--ingestion-key <key>]
```

| Параметр | Обязателен | Что это | По умолчанию |
| --- | --- | --- | --- |
| `--app <name>` | Нет | Приложение, к которому они относятся, в виде его `service.name`, которое хранится рядом с ними | |
| `--ingestion-key <key>` | Нет | Ключ приёма телеметрии проекта | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime data-checks apply`

Приводит проверки данных проекта в соответствие с YAML-файлом, чтобы они хранились в репозитории и проходили ревью как код. Ошибка в любом месте файла ничего не применяет и завершается с ошибкой. Формат файла описан в разделе [Проверки и сверки](/docs/data-observability/checks).

```bash
oneuptime data-checks apply <file> [--dry-run] [--prune]
```

| Параметр | Обязателен | Что это | По умолчанию |
| --- | --- | --- | --- |
| `--dry-run` | Нет | Показывает, что изменилось бы, и ничего не меняет | Выключен |
| `--prune` | Нет | Удаляет проверки, созданные предыдущим применением, которых больше нет в файле | Выключен |

### `oneuptime whoami`

Показывает URL и API-ключ, которые использует следующая команда, с замаскированным ключом, и контекст, из которого они взяты. Без `--check` не обращается к OneUptime. См. [Проверьте, что будет использовать CLI](/docs/cli/authentication#проверьте-что-будет-использовать-cli).

```bash
oneuptime whoami [--check]
```

| Параметр | Обязателен | Что это |
| --- | --- | --- |
| `--check` | Нет | Спрашивает OneUptime, принимает ли он ключ, и показывает проект ключа, версию вашего OneUptime и версию CLI |

### `oneuptime resources`

Выводит каждый вид записей, для которого у CLI есть команда: его команду, названия в единственном и множественном числе, тип и путь в API, а также общее число. JSON даёт для каждого `name`, `singularName`, `pluralName`, `modelType`, `apiPath`, `operations` и `actions`.

```bash
oneuptime resources [--type <type>] [--search <term>]
```

| Параметр | Обязателен | Что это | По умолчанию |
| --- | --- | --- | --- |
| `--type <type>` | Нет | `database` для записей, `analytics` для телеметрии | Оба |
| `--search <term>` | Нет | Фильтрует ресурсы по имени команды, имени в единственном или множественном числе, или пути API | |

### `oneuptime doctor`

Проверяет учетные данные CLI, доступность сервера, соответствие версий CLI и сервера, аутентификацию, а с главным API-ключом — что нашли собственные проверки сервера: находки, которые «Состояние OneUptime» показывает в Admin Dashboard, из `/api/admin/health/doctor`.

```bash
oneuptime doctor [--json]
oneuptime doctor --compose [folder] [--logs] [--since <duration>] [--reference <reference>] [--all] [--fix] [--yes] [--bundle]
oneuptime doctor --kubernetes [-n <namespace>] [-r <release>] [--kube-context <context>] [--logs] [--since <duration>] [--component <component>] [--all]
```

Проверка `server-health` не проходит, когда сервер сообщает о находке, которую нужно исправить, например что PostgreSQL не отвечает, и тогда команда завершается с кодом 1. Она предупреждает, когда находка заслуживает только внимания или когда одна из проверок сервера не смогла выполниться, и проходит, только если сервер не нашёл ничего плохого. Каждая находка выводится под проверкой вместе с её исправлением. С любым другим API-ключом проверка пропускается.

С `--json` у проверки `server-health` есть список `findings`, где у каждой находки есть стабильный `id` сервера (например `postgres` или `setup-email`), `level` (`fix` или `warn`), `title`, `sentence`, `fix` и `link` (страница Admin Dashboard или руководство, где это исправляется), и список `unchecked` с проверками, которые не смогли выполниться, у каждой из которых есть `check`, `title` и `sentence`.

With `--compose` or `--kubernetes`, it checks an installation itself, with no API key. `--compose` runs the checks of `npm run doctor` in the folder OneUptime was installed in with Docker Compose, the one given or the current one: that folder's own checks, so always those of the release installed there. `--kubernetes` checks the Helm release that `kubectl` reaches, on any computer with `kubectl`, Windows included, with no bash, jq or curl: each pod and why one does not start or keeps restarting, the nodes they run on, the migrate Job of an upgrade, the PersistentVolumeClaims, autoscaling, what the chart found in your values, what OneUptime says is wrong with itself, asked inside the app pod, and whether the address people open reaches this OneUptime from your computer with a certificate it trusts. `--context` names the kubectl context there, as `--kube-context` does. `diagnose.sh` still checks the databases from inside their pods, resource use and the ingress, and writes the support bundle.

Both print what they found worst first, each finding with its fix, under the ids `npm run doctor` and `diagnose.sh` give them, and what OneUptime says is wrong with itself in the same words. With `--json` both print the run as one JSON document of one shape, the one `Scripts/Install/DoctorReport.schema.json` describes, whose `tool` is `npm-run-doctor` for `--compose` and `oneuptime-doctor` for `--kubernetes`. With `-q` they print nothing when all is well, and otherwise only what needs attention. Both exit with `0` when nothing needs fixing, `1` when something does, and `2` when the checks, or some of them, could not run, as `npm run doctor` and `diagnose.sh` do.

| Option | Required | What it is | Default |
| --- | --- | --- | --- |
| `--compose [folder]` | No | Check the OneUptime installed with Docker Compose in this folder, with the checks of `npm run doctor` | The current folder |
| `--kubernetes` | No | Check the OneUptime Helm release that `kubectl` reaches | |
| `-n, --namespace <namespace>` | No | With `--kubernetes`: the namespace OneUptime runs in | The namespace of the pods labelled `appname=oneuptime` |
| `-r, --release <release>` | No | With `--kubernetes`: the Helm release | Read from the app pod's labels |
| `--kube-context <context>` | No | With `--kubernetes`: the kubectl context to use | The current context |
| `--component <component>` | No | With `--kubernetes`: read the logs of this component only, such as `app` or `nginx` | Every component |
| `--all` | No | List the checks that passed too | |
| `--logs` | No | Show the errors each component logged | |
| `--since <duration>` | No | With `--logs`: how far back to read, such as `30m`, `6h` or `2d` | `1h` |
| `--reference <reference>` | No | With `--compose`: show the log lines that name the reference an error message gave | |
| `--fix` | No | With `--compose`: offer each fix it can make, and make it when you answer yes | |
| `--yes` | No | With `--fix`: make every fix it offers without asking | |
| `--bundle` | No | With `--compose`: also write one archive to attach to a support request. On Kubernetes, `diagnose.sh --bundle` writes it | |

### `oneuptime logs`

Запрашивает и отслеживает журналы приложений с удобными фильтрами по сервису, уровню важности, периоду и тексту.

```bash
oneuptime logs [--service <name>] [--severity <level>] [--since <duration>] [--search <text>] [--limit <n>] [-f, --follow] [--interval <seconds>]
```

| Параметр | Обязателен | Что это | По умолчанию |
| --- | --- | --- | --- |
| `--service <name>` | Нет | Фильтр по имени сервиса или UUID | |
| `--severity <level>` | Нет | Фильтр по уровню важности: `Trace`, `Debug`, `Information`, `Warning`, `Error` или `Fatal` | |
| `--since <duration>` | Нет | Относительный период, например `15m`, `1h`, `24h`, `7d`, или метка времени ISO | `1h` |
| `--search <text>` | Нет | Фильтр записей журнала, содержащих этот текст | |
| `--limit <n>` | Нет | Максимальное число записей журнала на запрос | `50` |
| `-f, --follow` | Нет | Продолжать опрос новых записей до прерывания | |
| `--interval <seconds>` | Нет | Интервал опроса в секундах при включенном `--follow`. После каждого опроса без новых записей ожидание удваивается, до 30 секунд, и возвращается к этому интервалу, когда приходят новые записи | `2` |

### `oneuptime completion`

Генерирует скрипт автодополнения оболочки для `bash`, `zsh` или `fish`.

```bash
oneuptime completion <shell>
```

| Аргумент | Обязателен | Что это |
| --- | --- | --- |
| `<shell>` | Да | Целевая оболочка: `bash`, `zsh` или `fish` |

### `oneuptime version`

Выводит версию CLI, как и `oneuptime --version`.

```bash
oneuptime version
```

### `oneuptime help`

Показывает справку по CLI или по команде.

```bash
oneuptime help [command]
```

## Переменные окружения

| Переменная | Что делает |
| --- | --- |
| `ONEUPTIME_API_KEY` | API-ключ, когда его не задаёт флаг `--api-key` |
| `ONEUPTIME_URL` | Адрес вашего OneUptime, когда его не задаёт флаг `--url` |
| `ONEUPTIME_TELEMETRY_INGESTION_KEY` | Ключ приёма телеметрии, с которым пишут `oneuptime deploy`, `oneuptime dbt upload` и `oneuptime dsym upload`, когда его не задаёт флаг `--ingestion-key` |
| `NO_COLOR` | Заданная с любым значением, отключает цвета |

## Файлы

| Файл | Что хранит |
| --- | --- |
| `~/.oneuptime/config.json` | Сохранённые контексты, их API-ключи и текущий контекст |

## Коды выхода

| Код | Значение |
| --- | --- |
| `0` | Получилось |
| `1` | Не получилось: OneUptime отклонил запрос, или команда была неверной |
| `2` | Нет пригодного API-ключа: не найден, недействителен или ниже своего плана |
| `3` | Не найдено: OneUptime ответил `404` |

Примеры см. в разделе [Коды выхода](/docs/cli/scripting#коды-выхода).

## Дальнейшие шаги

:::cards
- [Обзор CLI](/docs/cli/index): Установить CLI и выполнить первые команды.
- [Операции с ресурсами](/docs/cli/resource-operations): Примеры каждой операции.
- [Скрипты и CI/CD](/docs/cli/scripting): CLI в скриптах и конвейерах.
:::
