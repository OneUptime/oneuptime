# Сервер MCP

MCP-сервер OneUptime позволяет ИИ-ассистенту работать с вашим проектом OneUptime напрямую. Подключите Claude, Cursor, VS Code с GitHub Copilot или любой другой клиент Model Context Protocol (MCP) и попросите его разобраться с инцидентом, запросить логи и трассировки, подтвердить оповещение или настроить монитор: он вызывает инструменты OneUptime с вашими правами или с правами API-ключа.

:::cards
- [Подключение клиента](#подключение-клиента): Передайте клиенту адрес сервера и войдите.
- [Вход через OneUptime](#вход-через-oneuptime): Что может подключённый клиент и как его отключить.
- [Получение API-ключа](#получение-api-ключа): Для агента, который работает без присмотра.
- [Устранение неполадок](#устранение-неполадок): Проблемы со входом, правами и подключением.
:::

Эта страница об ИИ-ассистентах, которые подключаются к OneUptime. Чтобы, наоборот, OneUptime AI использовал инструменты других MCP-серверов, например AWS или GitHub, см. [Внешние MCP-серверы](/docs/ai/external-mcp-servers).

## Как это работает

MCP-сервер входит в каждый экземпляр OneUptime, находится по пути `/mcp` на том же адресе, что и панель управления, и использует транспорт streamable HTTP. Ничего устанавливать не нужно.

- **OneUptime Cloud**: `https://oneuptime.com/mcp`
- **Собственный хостинг**: `https://your-oneuptime-domain.com/mcp`

```mermaid title="Как клиент добирается до вашего проекта"
flowchart TB
    C["Ваш MCP-клиент:<br/>Claude, Cursor,<br/>VS Code"] -->|"HTTP на /mcp"| M["MCP-сервер<br/>OneUptime"]
    M --> W{"Как клиент<br/>себя называет?"}
    W -->|"он вошёл"| P["Как вы, в<br/>выбранном<br/>проекте"]
    W -->|"API-ключ"| K["Как ключ, в<br/>проекте ключа"]
    W -->|"ни то,<br/>ни другое"| U["Только<br/>инструменты<br/>публичных<br/>страниц<br/>статуса"]
    P --> A["API OneUptime,<br/>ровно с этими<br/>правами"]
    K --> A
```

Сервер не хранит состояние: он не выдаёт идентификаторы сессий, и каждый запрос самостоятелен, поэтому он работает за балансировщиками нагрузки и с несколькими репликами.

## Что охватывают инструменты

- **Мониторы**: создание и настройка мониторов, проверка их статуса и просмотр истории.
- **Реагирование на инциденты**: создание, подтверждение и разрешение инцидентов, добавление внутренних или публичных заметок и сопровождение до разрешения.
- **Оповещения**: подтверждение и разрешение оповещений, добавление заметок и управление состояниями и уровнями важности оповещений.
- **Команды и дежурства**: управление командами и политиками дежурств.
- **Страницы статуса**: управление страницами статуса и публикация объявлений.
- **Плановое обслуживание**: создание и управление событиями обслуживания.
- **Телеметрия**: запросы к логам, метрикам, трассировкам, исключениям, логам мониторов, событиям безопасности и не только, только чтение.

Есть инструменты создания, получения, перечисления, обновления, удаления и подсчёта для 68 видов записей, инструменты перечисления и подсчёта для 9 видов телеметрии и инструменты, созданные для реагирования на инциденты. У вида записей, в которых после создания нельзя изменить ни одного поля, например у связи инцидента с оповещением, нет инструмента обновления. Инструменты только для чтения помечены `readOnlyHint`, а каждый инструмент, который что-то меняет, — `destructiveHint`, поэтому клиент может сам выполнять вызовы только для чтения и спрашивать вас перед любым изменением. `openWorldHint` отмечает инструменты, которые выходят за пределы вашего проекта: инструменты публичных страниц статуса; изменения, которые показываются на странице статуса и отправляются её подписчикам, например новый инцидент, смена его состояния или публичная заметка; приглашения, которые отправляются по почте людям, пока не обязательно состоящим в вашем проекте; и инструменты, которые создают или меняют монитор, хранилище данных или BI-инструмент, ведь после этого OneUptime обращается к адресу, который вы указали. Неудачный вызов инструмента возвращается как результат инструмента (`isError: true`) с `statusCode`, подробностями и подсказкой, а не как ошибка протокола MCP, поэтому агент может прочитать сбой и исправиться. По умолчанию `tools/list` возвращает компактный набор `core` (до 60 инструментов), чтобы IDE-клиенты укладывались в свои ограничения; добавьте `?toolsets=core,incidents,monitors,telemetry` или `?toolsets=all`, чтобы выбрать отображаемые группы инструментов. Поля дат и цветов принимают обычные строки ISO-8601 (`"2026-07-04T00:00:00Z"`) и hex-цвета (`"#ff0000"`) наряду с типизированными объектами.

## Прежде чем начать

- Экземпляр OneUptime: OneUptime Cloud или собственный.
- MCP-клиент, например Claude Code, Claude, VS Code с GitHub Copilot или Cursor.
- Учётная запись OneUptime для входа или API-ключ OneUptime для агента, который работает без присмотра. Инструментам публичных страниц статуса не нужно ни то, ни другое.
- В OneUptime Cloud — тариф Growth или выше: подключение MCP-клиента доступно на тех же тарифах, что и API-ключи.

## Подключение клиента

Передайте клиенту адрес сервера и больше ничего. Когда ему впервые понадобятся ваши данные, он откроет OneUptime в вашем браузере, чтобы вы вошли (см. [Вход через OneUptime](#вход-через-oneuptime)). На собственном экземпляре используйте `https://your-oneuptime-domain.com/mcp` вместо `https://oneuptime.com/mcp`.

:::tabs
@tab Claude Code
```bash
claude mcp add --transport http oneuptime https://oneuptime.com/mcp
```
Затем выполните `/mcp` в Claude Code и выберите **oneuptime**, чтобы войти.
@tab Claude
В Claude откройте **Customize → Connectors**, выберите **Add custom connector** и введите `https://oneuptime.com/mcp`. Claude попросит вас войти в OneUptime, когда ему впервые понадобятся ваши данные.
@tab VS Code
Добавьте это в конфигурацию MCP (где она находится, см. в разделе [VS Code с GitHub Copilot](#vs-code-с-github-copilot)). VS Code откроет OneUptime для входа, когда вы запустите сервер:
```json
{
  "servers": {
    "oneuptime": {
      "type": "http",
      "url": "https://oneuptime.com/mcp"
    }
  }
}
```
@tab Cursor
```json
{
  "mcpServers": {
    "oneuptime": {
      "url": "https://oneuptime.com/mcp"
    }
  }
}
```
@tab ChatGPT
В ChatGPT откройте Настройки > Приложения и коннекторы, выберите Создать и введите `https://oneuptime.com/mcp`. ChatGPT попросит вас войти в OneUptime, когда ему впервые понадобятся ваши данные.
@tab Codex CLI
```bash
codex mcp add oneuptime --url https://oneuptime.com/mcp
```
Затем выполните `codex mcp login oneuptime`, чтобы войти.
@tab Windsurf
```json
{
  "mcpServers": {
    "oneuptime": {
      "serverUrl": "https://oneuptime.com/mcp"
    }
  }
}
```
:::

Любой другой клиент, поддерживающий авторизацию MCP, работает так же: дайте ему адрес, и всё остальное он найдёт сам. Протокол описан в разделе [Вход (OAuth 2.1)](#вход-oauth-21).

В панели управления тоже есть эти шаги, с уже подставленным адресом вашего экземпляра: **Настройки проекта → ИИ → MCP-сервер**. А в любом ресурсе (мониторе, инциденте, странице статуса и так далее) раскройте **Для разработчиков** в его боковом меню и выберите **ИИ-ассистенты**: эта страница также предлагает промпты, в которых названы ресурс и его ID, чтобы ассистент сразу его нашёл. Для ресурса, для которого у MCP-сервера ещё нет инструментов, например группы мониторов, страница показывает, как ассистент, умеющий выполнять команды, может работать с ним через REST API.

## Вход через OneUptime

Проще всего подключиться, передав MCP-клиенту адрес сервера и больше ничего. Когда клиенту впервые понадобятся ваши данные, он откроет страницу OneUptime в вашем браузере:

:::steps
1. Войдите в OneUptime, если вы ещё не вошли.
2. Выберите проект, в котором должен работать клиент.
3. Выберите **Чтение и запись** или **Только чтение**.
4. Нажмите **Разрешить**.
:::

После этого клиент действует в этом проекте от вашего имени. Не нужно создавать, копировать или менять API-ключ, и ничего секретного не хранится в файле конфигурации.

Что может подключённый клиент:

- **У него ваши права, и никогда больше.** Что ваши команды разрешают вам в проекте, то может и клиент. Если ваша роль меняется или вы покидаете проект, это действует со следующего запроса клиента. Уход из проекта также отключает клиента: его авторизация удаляется, и если вы вернётесь в проект, клиента нужно будет подключить снова.
- **Только чтение значит только чтение.** Клиент, авторизованный только для чтения, может использовать инструменты `get_`, `list_` и `count_`. Инструменты, которые создают, обновляют, удаляют, подтверждают или разрешают, отклоняются MCP-сервером и стоящим за ним API OneUptime. Вы никогда не можете дать клиенту больше доступа, чем он запросил.
- **Он работает с одним проектом.** Чтобы использовать второй проект, подключите клиента снова и выберите этот проект.
- **Он работает только через MCP-сервер.** Токен доступа клиента принимается конечной точкой MCP и больше нигде. Его нельзя использовать для прямого вызова REST API OneUptime.
- **Администраторы экземпляра не получают особого обращения.** Клиент, подключённый главным администратором, получает то, что команды этого человека дают ему в проекте, а не доступ ко всему экземпляру.

### Управление подключёнными клиентами

Каждый клиент, подключённый через вход, указан в **Настройки проекта → ИИ → MCP-сервер**, в разделе **Подключённые MCP-клиенты**, с тем, кто его подключил, что ему разрешено и когда он использовался последний раз. Вы видите клиентов, которых подключили сами; Владельцы проекта и Администраторы проекта видят всех.

Нажмите **Отключить**, чтобы отключить клиента. Он сразу перестаёт работать.

Клиент остаётся подключённым, пока его используют. Клиент, который не использовался 30 дней, должен войти снова.

### Кто может подключать клиентов

По умолчанию любой участник проекта может подключить MCP-клиента. Чтобы запретить это участникам команды, откройте страницу **Права доступа** команды, раскройте **Дополнительные настройки** внизу и добавьте разрешение **Authorize MCP Client** в **Заблокировать разрешения**. Клиенты, которых эти участники уже подключили, сразу перестают работать.

Если проект требует единого входа, войдите в проект через SSO в браузере, прежде чем авторизовать клиента. Подключение клиента действует столько же, сколько этот вход через SSO; когда он истекает или SSO-провайдер, через которого вы вошли, отключают или удаляют, подключите клиента снова.

В OneUptime Cloud подключение MCP-клиента доступно на тех же тарифах, что и API-ключи (Growth и выше).

В Enterprise Edition каждое изменение, которое делает подключённый клиент, записывается в журнал аудита от имени подключившего его человека, с названием клиента. Изменения, сделанные с API-ключом, показывают имя ключа.

## Получение API-ключа

Используйте API-ключ для агента, который работает без присмотра, например для запланированного задания или CI-конвейера, где некому войти.

:::steps
### Создайте ключ

Перейдите в **Настройки проекта → Расширенный → Ключи API** и нажмите **Создать: API-ключ**. Дайте ему имя, например "MCP Server".

### Выберите, что ему разрешено

В разделе **Доступ** выберите **Зритель** для агента, который только читает, или **Администратор проекта** для агента, который ещё и создаёт, обновляет и удаляет (см. [Права API-ключей](#права-api-ключей)).

### Скопируйте ключ

Нажмите **Создать: API-ключ**. OneUptime показывает ключ один раз, в диалоговом окне **Скопируйте API-ключ**: скопируйте его, прежде чем нажать **Готово**.
:::

API-ключи принадлежат одному проекту: MCP-сервер берёт проект из ключа, поэтому инструментам создания никогда не нужен аргумент `projectId`.

> [!WARNING]
> Никогда не давайте ИИ-агенту мастер-ключ. Мастер-ключ API OneUptime тоже принимается в этом заголовке и даёт администраторский доступ ко всему экземпляру. Всегда используйте API-ключ проекта с минимумом того, что нужно агенту: ключа только для чтения достаточно для всех инструментов `get_`, `list_` и `count_`.

## Подключение с API-ключом

Отправляйте ключ в заголовке `x-api-key`. Запрос с API-ключом никогда не просят войти. На собственном экземпляре используйте свой домен вместо `oneuptime.com`.

:::tabs
@tab Claude Code
```bash
claude mcp add --transport http oneuptime https://oneuptime.com/mcp --header "x-api-key: your-api-key-here"
```
@tab Claude Desktop
Добавьте это в `claude_desktop_config.json`, в `~/Library/Application Support/Claude/` на macOS, `%APPDATA%\Claude\` в Windows или `~/.config/Claude/` в Linux:
```json
{
  "mcpServers": {
    "oneuptime": {
      "transport": "streamable-http",
      "url": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "your-api-key-here"
      }
    }
  }
}
```
@tab VS Code
Входная переменная с `"password": true` запрашивает ключ при запуске сервера, а не хранит его открытым текстом:
```json
{
  "servers": {
    "oneuptime": {
      "type": "http",
      "url": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "${input:oneuptime-api-key}"
      }
    }
  },
  "inputs": [
    {
      "type": "promptString",
      "id": "oneuptime-api-key",
      "description": "OneUptime API Key",
      "password": true
    }
  ]
}
```
@tab Cursor
```json
{
  "mcpServers": {
    "oneuptime": {
      "url": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "your-api-key-here"
      }
    }
  }
}
```
@tab ChatGPT
```json
{
  "url": "https://oneuptime.com/mcp",
  "headers": {
    "x-api-key": "your-api-key-here"
  }
}
```
@tab Codex CLI
```bash
codex mcp add oneuptime --url https://oneuptime.com/mcp --header "x-api-key: your-api-key-here"
```
@tab Windsurf
```json
{
  "mcpServers": {
    "oneuptime": {
      "serverUrl": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "your-api-key-here"
      }
    }
  }
}
```
:::

## VS Code с GitHub Copilot

VS Code 1.99 и новее поддерживает MCP-серверы в GitHub Copilot Chat без дополнений.

:::steps
### Проверьте, что вам нужно

VS Code 1.99 или новее, с установленным расширением GitHub Copilot, выполненным входом и включённым GitHub Copilot Chat.

### Откройте конфигурацию MCP

Нажмите `Ctrl+Shift+P` (`Cmd+Shift+P` на macOS), введите "MCP: Open User Configuration" и нажмите Enter. Откроется или будет создан файл `mcp.json`. Только для одного рабочего пространства создайте вместо этого `.vscode/mcp.json` в нём.

### Добавьте OneUptime

Вставьте конфигурацию VS Code выше: ту, что без ключа, для входа, или ту, что с API-ключом.

### Запустите сервер

Нажмите `Ctrl+Shift+P` (`Cmd+Shift+P` на macOS), введите "MCP: List Servers" и выберите **oneuptime**, чтобы запустить его. В первый раз VS Code попросит вас доверять серверу, а затем войти или ввести API-ключ.

### Спросите Copilot

Откройте GitHub Copilot Chat в режиме агента и спросите, например: "Какие мониторы у меня есть в OneUptime?", "Покажи последние инциденты" или "Создай новый монитор для https://example.com".
:::

## Аутентификация

MCP-сервер работает тремя способами.

### Публичные инструменты (без аутентификации)

Без API-ключа и без входа клиент может использовать публичные инструменты:

- **`oneuptime_help`**: справка и рекомендации по MCP-инструментам OneUptime
- **`oneuptime_list_resources`**: ресурсы и то, что можно делать с каждым из них
- **`oneuptime_describe_resource`**: поля ресурса и то, как по ним фильтровать, сортировать и выбирать
- **`search_docs`**: поиск по встроенной документации OneUptime
- **`read_docs`**: чтение страницы документации целиком в формате Markdown
- **`get_public_status_page_overview`**: обзор публичной страницы статуса
- **`get_public_status_page_incidents`**: инциденты публичной страницы статуса
- **`get_public_status_page_scheduled_maintenance`**: её события обслуживания
- **`get_public_status_page_announcements`**: её объявления

Инструменты публичных страниц статуса принимают ID страницы статуса (UUID) или её доменное имя. Чтобы использовать только их, подключитесь с адресом и без учётных данных:

```json
{
  "mcpServers": {
    "oneuptime": {
      "transport": "streamable-http",
      "url": "https://oneuptime.com/mcp"
    }
  }
}
```

Владельцы страницы статуса могут отключить для неё доступ по MCP: на странице статуса откройте **Общий доступ и отчеты** в разделе **Расширенный** её бокового меню, откройте вкладку **MCP** и выключите **Включить MCP-сервер**. Переключатель сохраняется сразу при переключении. Доступ по MCP включён по умолчанию. Пока он выключен, четыре инструмента `get_public_status_page_*` возвращают ошибку для этой страницы статуса; сайт страницы статуса, её RSS-лента и её публичный JSON API не затрагиваются, а инструменты страниц статуса, требующие входа (`get_status_page`, `list_status_pages` и так далее), продолжают работать для собственного проекта страницы.

### Вход (OAuth 2.1)

Любому другому инструменту нужно знать, кто его вызывает. Клиент, который не отправляет учётных данных и вызывает один из них, получает `401 Unauthorized` с заголовком `WWW-Authenticate`, указывающим на метаданные защищённого ресурса сервера. Это сигнал, по которому MCP-клиент выполняет ваш вход; `initialize`, `tools/list` и публичные инструменты никогда его не требуют.

Сервер реализует [спецификацию авторизации MCP](https://modelcontextprotocol.io/specification/latest/basic/authorization):

- **Поток**: authorization code OAuth 2.1 с PKCE (только `S256`). Токены доступа отправляются как `Authorization: Bearer`.
- **Обнаружение**: метаданные защищённого ресурса (RFC 9728) и метаданные сервера авторизации (RFC 8414). Издатель и ресурс — оба `https://<host>/mcp`.
- **Идентификация клиента**: Client ID Metadata Document (ID клиента — это URL `https`, который сервер загружает) или динамическая регистрация клиентов (RFC 7591). Ни одного клиента не должен регистрировать администратор.
- **Области**: `mcp:read` для инструментов `get_`, `list_` и `count_`; `mcp:write` добавляет все инструменты, которые что-то меняют, и включает `mcp:read`. Токен только для чтения, вызывающий инструмент записи, получает `403` с `error="insufficient_scope"`.
- **Срок жизни токенов**: токен доступа действует час. Токен обновления действует 30 дней и заменяется при каждом использовании; использование уже заменённого токена обновления завершает подключение.
- **Индикаторы ресурса** (RFC 8707): токен выдаётся для `https://<host>/mcp` и больше нигде не принимается.
- **Отзыв** (RFC 7009): отзыв любого из двух токенов завершает подключение.

### API-ключ

Агент, который работает без присмотра, отправляет API-ключ OneUptime в одном из этих заголовков:

- `x-api-key`: ваш API-ключ OneUptime
- `Authorization`: bearer-токен с вашим API-ключом (например, `Bearer your-api-key-here`)

Схема `Bearer` не чувствительна к регистру. Запрос с API-ключом никогда не просят войти.

В OneUptime Cloud API-ключи работают, только пока проект на тарифе **Growth** или выше. Ниже каждый инструмент, которому нужен ключ, отвечает `402` с сообщением, называющим тариф, и агенту говорят не повторять попытку. Ничего не удаляется: ключ снова работает как есть, как только проект вернётся на Growth, и ничего не нужно переподключать. Клиент, подключённый через вход, действует как человек и продолжает работать ([API-ключи и SCIM ниже своего тарифа](/docs/api-reference/api-reference#api-ключи-и-scim-ниже-их-плана)).

## Доступные конечные точки

| Конечная точка | Метод | Описание |
| --- | --- | --- |
| `/mcp` | POST | Запросы JSON-RPC для вызовов инструментов и других операций |
| `/mcp` | GET | Без SSE-заголовка `Accept`: короткое JSON-описание сервера. С ним: `405`, потому что сервер без состояния не предлагает отдельного SSE-потока (клиенты, следующие спецификации, продолжают без него) |
| `/mcp` | DELETE | Ничего не делает: сервер не хранит состояние, поэтому завершать нечего |
| `/mcp/health` | GET | Проверка работоспособности |
| `/mcp/tools` | GET | Список инструментов в виде простого REST |

MCP-клиенты, которые входят, также используют конечные точки OAuth ниже. Клиент находит их сам; они перечислены для тех, кто пишет клиента или настраивает прокси.

| Конечная точка | Метод | Описание |
| --- | --- | --- |
| `/mcp/.well-known/oauth-protected-resource` | GET | Метаданные защищённого ресурса (RFC 9728). Также по адресу `/.well-known/oauth-protected-resource/mcp` |
| `/.well-known/oauth-authorization-server/mcp` | GET | Метаданные сервера авторизации (RFC 8414). Также по адресу `/mcp/.well-known/oauth-authorization-server` |
| `/mcp/oauth/authorize` | GET | Конечная точка авторизации: куда клиент отправляет ваш браузер для входа |
| `/mcp/oauth/token` | POST | Конечная точка токенов: обменивает код авторизации или токен обновления |
| `/mcp/oauth/register` | POST | Динамическая регистрация клиентов (RFC 7591) |
| `/mcp/oauth/revoke` | POST | Отзыв токенов (RFC 7009) |

Чтобы проверить, что сервер работает, и получить список его инструментов:

```bash
curl https://oneuptime.com/mcp/health
curl https://oneuptime.com/mcp/tools
```

## Tools not available yet

This server does not offer the following tools of OneUptime's MCP server yet. They are not listed, and a client that calls one by name is told that nothing was done and which issue tracks what the tool waits on.

- **Setting things up**: `apply_setup_health_fix`, `set_up_paging`, `add_to_on_call_policy`, `invite_people`, `set_how_to_reach_me`, `add_monitors_to_status_page`, `who_is_told`, whose Ask AI setup actions are not ported yet ([issue 15674](https://github.com/OneUptime/oneuptime/issues/15674))
- **Data Security**: `query_data_security_proposals`, `draft_data_security_rule`, `scrub_data_security_finding`, `judge_data_security_finding`, `change_data_security_issue`, `set_data_store_owners`, `save_data_security_rule`, `respond_on_data_store`, `fix_data_security_issue_with_ai`, `decide_data_security_proposal`, whose Ask AI Data Security actions are not ported yet ([issue 14516](https://github.com/OneUptime/oneuptime/issues/14516))

Every other tool this page names works.

## Инструменты для реагирования на инциденты

Помимо инструментов для каждого вида записей, у сервера есть инструменты, созданные для реагирования на инциденты и оповещения:

- **`acknowledge_incident`** / **`resolve_incident`**: перевести инцидент в состояние проекта Acknowledged или Resolved, как это делает кнопка в панели управления
- **`acknowledge_alert`** / **`resolve_alert`**: то же самое для оповещений
- **`add_incident_note`**: добавить к инциденту заметку с `visibility: "internal"` (только для тех, кто видит инцидент, по умолчанию) или `visibility: "public"` (публикуется на странице статуса). Поддерживается Markdown
- **`add_alert_note`**: добавить к оповещению внутреннюю заметку

Типичный цикл: `list_incidents` → `acknowledge_incident` → расследование с `list_logs` → `add_incident_note` (публичная) → `resolve_incident`.

Инструмент **`oneuptime_whoami`** возвращает проект, которому принадлежат ваши учётные данные (его ID и имя). Для клиента, который вошёл, он также сообщает, под чьим именем выполнен вход и можно ли вносить изменения. Это хороший первый вызов, чтобы агент сориентировался, а поскольку инструменты создания берут `projectId` из учётных данных, агенту никогда не нужно передавать ID проекта.

Инструмент **`get_setup_health`** проверяет, что в проекте настроено неверно или отсутствует (мониторы без политики дежурств, неподтверждённые каналы уведомлений, отключённые зонды, страницы статуса без мониторов), и возвращает рекомендуемое исправление для каждого пункта. Он ничего не изменяет. It answers a client that signed in, as the Setup health page answers a member of the project, and refuses an API key.

Инструмент **`oneuptime_call_read_tool`** запускает любой инструмент проекта только для чтения, найденный через `oneuptime_list_resources` — например, `list_security_events`, `get_runbook` или `get_data_table_lineage` — даже если он не включён напрямую в набор по умолчанию `core`. Передайте `tool` и необязательный объект `arguments`. Он ничего не изменяет и отклоняет инструменты записи; подключайтесь с `?toolsets=all` или набором нужной области, чтобы вызывать инструменты записи вне `core`.

Инструмент **`get_data_table_freshness`** сообщает агенту, актуальна ли таблица, за которой следит Data Observability, прежде чем он воспользуется её данными: актуальна или отстаёт от собственного ритма таблицы, когда она менялась в последний раз, её открытые оповещения и как прошёл последний запуск каждого конвейера, который в неё пишет. Передайте `table` как `schema.table`, только имя таблицы или её ID. Он ничего не меняет.

Инструмент **`get_data_table_lineage`** сообщает агенту, из чего строится таблица, за которой следит Data Observability, и что строится из неё, прежде чем он изменит таблицу или доверится её данным: вышестоящие и нижестоящие таблицы, которые отстают, удалены, имеют открытые оповещения или чей конвейер не прошёл последний запуск, сначала ближайшие, каждая с числом шагов до неё, затем остальные, конвейеры, которые загружают её источники извне, и BI-дашборды, построенные на ней. Он проходит три шага в каждую сторону или до пяти с `depth`. Передайте `table` так же, как для `get_data_table_freshness`. Он ничего не меняет.

Инструмент **`oneuptime_move_in_list`** перемещает строку упорядоченного списка, например уровень серьёзности инцидента, состояние инцидента или статус монитора, на место другой строки, как это делает перетаскивание в панели управления: строки между ними сдвигаются на одно место, а в ответ он возвращает каждую строку, номер которой изменился. Передайте `resource` (например, `Incident Severity`), `id` строки и `placeOfId`, ID строки, место которой она занимает. Запись номера строки через её инструмент `update_` ставит только эту строку, рядом с любой строкой, у которой уже есть этот номер.

## Tools for investigating

These tools find out what happened in your project, from its telemetry, its infrastructure, its incidents and alerts, its monitors and SLOs, and the people who were paged. They change nothing, so a read-only connection can use them too:

- **`lookup_context`**: the project's services, its metric names and the attributes its telemetry carries, so the other tools are called with exact names
- **`search_logs`** / **`log_histogram`**: the log lines that match, and how many there are of each severity over time
- **`get_trace`** / **`query_traces`**: one trace's spans as a tree, and how long operations take and how often they fail
- **`query_metrics`**: a metric over time, as one number or as one series for each value of an attribute
- **`baseline_anomaly`**: whether a metric is normal for this hour of the week, judged by its earlier weeks
- **`top_exceptions`**: the open exceptions seen most, when each was first and last seen, and where in the code it happened
- **`get_profile_hotspots`** / **`compare_profiles`** / **`get_profile_function`**: where a profiled service spends its CPU time or memory, what took more of it after a change, and one function's part of it
- **`recent_changes`**: deploys, changes in connected cloud accounts, new exceptions, monitors that went down or up, and maintenance, in one list, the newest first
- **`get_change_details`**: one change from `recent_changes`, by its `changeId`: its service, version, commit and environment, and for a deploy whose commit is in a repository connected to OneUptime on GitHub, GitLab, Forgejo or Gitea that you can read, the commits it shipped since the service's previous deploy, with their pull or merge requests and the files they touched
- **`query_feature_flag_impact`**: whether a variant of a feature flag your telemetry names (OpenTelemetry `feature_flag.*`) did worse than the flag's baseline: its span error rate, p99 latency, exceptions per span and RUM sessions with an error, the regressions first
- **`find_code_for_exception`**: for an exception from `top_exceptions`, the repository connected to OneUptime its code is in and the files and lines its stack trace names, each with whether `read_code_file` opens it
- **`search_code`** / **`read_code_file`**: the file paths of a repository connected to OneUptime that match a part of their name, and a file's lines, numbered, on its main branch, another branch or a commit, with values that look like secrets or personal data hidden
- **`query_incidents`** / **`query_alerts`**: the open ones, or the latest, with their state, severity and owners; or one of them in full, by its ID
- **`search_incidents`** / **`search_alerts`**: past ones that say what happened, in any words, the closest first
- **`get_incident_timeline`** / **`get_alert_timeline`**: what was done about one of them, when and by whom: its state changes, notes and feed
- **`get_ai_investigation`**: what OneUptime AI's investigation of one of them found: the root cause analysis it posted to the timeline, how its latest runs went, or why none has run yet
- **`query_monitors`**: the monitors with their status, what is broken first, or one of them with its owners and when its status last changed
- **`query_slos`**: the SLOs with how they did at their last evaluation, or one of them with its rules and its error budget policy
- **`query_on_call_policies`** / **`get_on_call_status`** / **`query_on_call_pages`**: whom each on-call policy pages, who is on call now, and the pages that were sent and who acknowledged them. Who was notified is each person's own to read, so signed in you see whether you were, and an API key is refused `query_on_call_pages`
- **`query_runbooks`**: the runbooks, or one of them with what each step does and how its latest runs went
- **`query_rum_applications`** / **`query_rum_web_vitals`**: the applications people use and whether data comes from each, and how quickly the pages of one show, against the time before
- **`query_ai_insights`**: the early warnings OneUptime AI found in the telemetry (new or spiking exceptions, error-log spikes, slower traces, drifting metrics), the latest first, with how each was triaged; or one of them with its evidence
- **`list_ai_insights`**: the same insights as the closed-loop toolset lists them: by severity, type and verdict too, with the AI runs that triaged and fixed each and a link to each, or one of them with its evidence
- **`list_auto_remediation_suggestions`**: the fixes OneUptime AI proposed for the incidents and alerts you can see, the latest first: each with its runbook or command plan, why AI proposed it, whether it ran and whether the fix held. By incident, alert, status or verification
- **`list_code_tasks`**: what people and OneUptime asked AI to do in the code of the repositories you can read, the latest first, as **Code** lists it: each request's state, its latest reply, its pull request and the lines it changed. In one repository, by state, title or number, or the pull requests' production reviews
- **`get_ai_outcomes`**: what OneUptime AI's work came to over the last twelve weeks, as **AI** > **Results** shows it: the pages it kept from waking people, the fixes production verified, the root causes people confirmed, what it did for Data Security and the leaks caught before they merged, week by week. With `part` and `outcome`, the records one of those numbers counts
- **`query_telemetry_resources`** / **`query_resource_telemetry`**: the infrastructure the project watches (hosts, clusters, Docker and Podman hosts, virtualization and storage, databases, network devices, serverless functions, IoT fleets and cloud resources) and when each was last seen, and one resource's metrics, log volume or operations
- **`query_containers`**: the containers of a Docker or Podman host: those that stopped reporting first, then the ones that use the most CPU or memory, or restart most
- **`search_security_events`** / **`security_event_summary`**: what was done, by whom and to what, and how many events there were of each class and severity. These two name addresses and people, which every other tool's answer leaves out

A tool reads what the API key or the person signed in may read in the dashboard, and nothing more. Its answer leaves out secrets, and personal data but for the security events', and links to the dashboard page that shows the same. To list them all, connect with `?toolsets=sre`.

The **`confirm_or_dismiss_insight`** tool does what the **Confirm** and **Dismiss** buttons of an insight do: `verdict: "Confirmed"` says the finding was worth raising, and `verdict: "Dismissed"` says it was not and closes the insight. Confirming a dismissed insight opens it again. Your answers tell OneUptime which of its findings help. It changes the insight, so a read-only connection cannot use it; to list it, connect with `?toolsets=closed-loop`.

The **`start_code_task`** tool asks AI to work in a repository, as the request box in **Code** does: `message` says what to investigate or fix, and an `incidentId`, `alertId` or `aiInsightId` gives it what you are looking at. It is held to what asking in **Code** is held to: the project's plan, permission to edit the repository, AI switched on in the project, the repository's connection, an LLM provider, the day's limits and a Runner online. The task starts from the repository's main branch, or from `baseBranch`, and opens a pull request when it changes code; `list_code_tasks` shows how it goes. It starts work, so a read-only connection cannot use it; to list it, connect with `?toolsets=closed-loop`.

The **`watch_pull_request_in_production`** tool asks OneUptime to follow a pull request it did not open, a person's or another agent's, through its merge and deploy to a production verdict: `pullRequestUrl`, or `codeRepositoryId` and `pullRequestNumber`, names it, and `checkType` says what production must show, such as an exception that stops or a span that gets faster. The **`get_pull_request_production_verdict`** tool reads where a followed pull request stands: not started, waiting for its deploy, watching, verified, regressed or unverifiable, with what was deployed and when. Watching a pull request changes what OneUptime follows, so a read-only connection can only read verdicts.

The **`trigger_runbook`** tool starts a run of a runbook, as **Run** on its page does: `runbookId` names it, an `incidentId`, `alertId` or `scheduledMaintenanceId` links the run to what it is about, and `inputs` gives its steps their values. It is held to what starting a run in the dashboard is held to: permission to run runbooks, a grant whose labels reach the runbook, an incident, alert or maintenance event you can read, and for a private incident or alert, its owners. It starts work, so a read-only connection cannot use it; to list it, connect with `?toolsets=closed-loop` or `?toolsets=workflows`.

The **`trigger_workflow`** tool runs a workflow, as **Run Workflow** in its Builder does: `workflowId` names it, `data` gives its trigger what to run with, `isDryRun` runs it without the steps that change things, and `failOnUnresolvedReferences` stops it on a `{{...}}` reference that resolves to nothing. A workflow whose trigger acts on a record takes the record by its number, such as `INC-8`, or by its ID. It is held to what running a workflow in the dashboard is held to: permission to run workflows, a grant whose labels reach the workflow, and the permissions the workflow runs with. A workflow that is off runs only when a person starts it, as a test run, so an API key cannot start one. It starts work, so a read-only connection cannot use it; to list it, connect with `?toolsets=closed-loop` or `?toolsets=workflows`.

## Инструменты для настройки

У сервера есть и действия настройки Спросить ИИ, по одному вызову на каждое: то, что вы настраиваете, а не по одной записи за раз. Каждое создаёт те же записи, что Спросить ИИ и пошаговые настройки создают для тех же ответов, с теми же проверками:

- **`set_up_website_monitoring`**: монитор сайта или API для адреса, который открывает инцидент, когда адрес не отвечает или отвечает ошибкой. Он ваш, а для адреса, который уже проверяет монитор, второй не создаётся
- **`set_up_service_monitor`**: один из мониторов, которые пошаговая настройка телеметрии рекомендует для сервиса, отправляющего телеметрию: для неудачных запросов, медленных запросов, необработанных исключений или всплеска журналов ошибок. Он открывает оповещение для вашей команды, а для монитора, который у сервиса уже есть, второй не создаётся
- **`set_up_paging`**: в проекте, который ещё никого не вызывает, его первая политика дежурства, которая вызывает вас и названных вами людей и команды при каждом новом инциденте и каждом новом оповещении
- **`add_to_on_call_policy`**: участники и команды, добавленные в политику дежурства, которая уже есть в проекте, на один из её уровней или новым уровнем, который вызывает их, когда никто не подтверждает. Того, кого уровень уже вызывает, второй раз не добавляют. Того, кто приглашён, но ещё не присоединился, добавляют по адресу, на который отправлено приглашение, и вызывают, когда он присоединится. Адрес без приглашения в проект не добавляется
- **`invite_people`**: люди, приглашённые в проект по электронной почте. Каждый получает письмо с приглашением от вашего имени, а адрес, который уже есть в проекте, повторно не приглашается. Их вызывают только после того, как они присоединятся, а `add_to_on_call_policy` может добавить их в политику дежурства по адресу ещё до этого
- **`set_how_to_reach_me`**: как вызовы доходят до вас, например сразу SMS, а через пять минут звонок. Заменяет ваши настройки в разделе Как со мной связаться и использует только подтверждённые вами способы. Номер для SMS или звонков, который администратор добавил за вас, считается здесь подтверждённым, если ваш сервер отправляет на него вызовы ещё до того, как вы его подтвердите
- **`publish_status_page`**: публичная страница статуса, на которой видны названные вами мониторы
- **`add_monitors_to_status_page`**: мониторы, добавленные на страницу статуса, которая уже есть в проекте
- **`who_is_told`**: кого оповещают, когда монитор недоступен, и что помешало бы до кого-то дозвониться. Ничего не меняет

Они действуют от вашего имени, вошедшего через OAuth: API-ключ проекта не может использовать восемь инструментов, которые что-то создают. Ваш клиент спрашивает вас перед каждым из них, а его ответ говорит, что было создано. О том, чего не хватает, например разрешения, адреса или места в тарифе, говорится ещё до того, как что-то создаётся.

## Инструменты для Безопасности данных

У сервера также есть [действия Безопасности данных из Спросить ИИ](/docs/data-security/integrations#спросить-ии), по одному вызову на каждое. Каждое вносит ровно то изменение, которое вносит его кнопка в Безопасности данных, от вашего имени и с вашими правами, после тех же проверок:

- **`query_data_security_proposals`**: то, что OneUptime AI предлагает и что ждёт человека, сначала самое рискованное. С `which: "data-types"` — типы данных, которые он нашёл и которые сканирования пока не ищут: имя, категория и чувствительность каждого, как он доказан, а также хранилища и поля, в которых он встречается, но никогда не значение. Ничего не меняет
- **`draft_data_security_rule`**: правило размещения данных, владельца или меток, составленное по предложению, например «персональные данные из ЕС должны оставаться в ЕС», с хранилищами, которые оно охватывает сегодня. Ничего не меняет
- **`scrub_data_security_finding`**: **Очистить** для находки в телеметрии
- **`judge_data_security_finding`**: **Подтвердить** или **Неконфиденциально** с причиной, и то же для похожих находок
- **`change_data_security_issue`**: **Открыть снова**, **Назначить**, **Принять риск** или **Не проблема**
- **`set_data_store_owners`**: владельцы хранилища, добавленные или удалённые
- **`save_data_security_rule`**: правило, которое составил `draft_data_security_rule`
- **`respond_on_data_store`**: действие реагирования через облачное подключение хранилища, например **Заблокировать публичный доступ**
- **`fix_data_security_issue_with_ai`**: **Исправить с ИИ**, пул-реквест, который кто-то проверяет и сливает
- **`decide_data_security_proposal`**: **Одобрить** или **Скрыть** предложение

Спросить ИИ спрашивает человека перед некоторыми из них в любом режиме, на карточке, которая говорит, что изменится, что перестанет работать и сколько это стоит: реагирование на хранилище, **Неконфиденциально**, **Принять риск**, **Не проблема**, изменение владельцев хранилища, сохранение правила, решение по предложению, очистка, которую что-то читает, и **Подтвердить** в проекте, который вызывает кого-то при критической проблеме. Этот сервер не может показать вам такую карточку, поэтому отклоняет эти действия, объясняет почему и называет страницу в OneUptime, где вы вносите изменение. Без неё ничего не выполняется.

Инструменты создания, обновления и удаления подчиняются тому же правилу, причём одинаково для клиента, вошедшего через OAuth, и для API-ключа, какие бы права у него ни были: операция записи, которая вносит одно из этих изменений, отклоняется теми же словами, и ответ называет ту же страницу. `update_data_security_issue` не меняет `status` на `Accepted` или `Not an issue`, `update_data_store_finding` не включает `isSuppressed`, как и `isConfirmed` там, где кого-то вызывают при критической проблеме, а `create_residency_rule` не сохраняет правило. Не вносят они и изменений, о которых OneUptime AI сначала спрашивает человека, что бы ни говорили его правила: тип данных, выключенный в `disabledDataTypeIds`, место, исключённое из сканирований хранилища в `scanExclusions`, или шаг плейбука безопасности, который сдерживает угрозу или реагирует на хранилище данных без чьего-либо одобрения. И `update_label` не переименовывает метку, которая говорит о продакшене, например `Production` или `env: prod`, в имя, которое об этом не говорит, а `delete_label` не удаляет такую метку: такая метка ограждает облачные ресурсы, на которых она стоит, от расписаний нерабочего времени и от правил ИИ, действующих без запроса, и отказ называет **Настройки проекта → Базовый → Метки**, где вы вносите это изменение.

Любая другая операция записи выполняется как прежде: проблема, открытая снова, назначенная или устранённая, находка, снова отмеченная как конфиденциальная, правило, переименованное или выключенное, тип данных, включённый снова, любая другая метка, переименованная или удалённая. `oneuptime_describe_resource` говорит, какие операции записи ресурса отклоняются, и агенту говорят не повторять такую операцию и не выполнять её другим способом.

Остальные действуют от вашего имени, после входа через OAuth: API-ключ проекта не может их использовать и использует только два, которые ничего не меняют. На собственном сервере `MCP_READ_ONLY=true` оставляет только инструменты, которые ничего не меняют, а `MCP_ALLOW_DESTRUCTIVE=false` запрещает удалять владельцев хранилища, потому что это их удаляет.

## Запросы к телеметрии

Логи, метрики, трассировки (span-ы), исключения, логи мониторов и другие виды телеметрии доступны как инструменты `list_` и `count_` только для чтения (`list_logs`, `list_metrics`, `list_spans`, `list_exception_instances`, `list_monitor_logs` и их двойники `count_`). Телеметрия поступает через OpenTelemetry, поэтому инструментов создания нет.

Всегда запрашивайте телеметрию с временным диапазоном. Поле запроса принимает значение или объект оператора:

```json
{
  "query": {
    "time": { "_type": "GreaterThan", "value": "2026-07-04T00:00:00.000Z" }
  },
  "sort": { "time": "DESC" },
  "limit": 50
}
```

Операторы: `EqualTo`, `NotEqual`, `IsNull`, `NotNull`, `EqualToOrNull`, `GreaterThan`, `LessThan`, `GreaterThanOrEqual`, `LessThanOrEqual`, `InBetween`, `Search` и `Includes`. Значения сортировки: `"ASC"` или `"DESC"`.

Инструменты `list_` и `count_` принимают любое поле, поэтому список инструментов остаётся достаточно коротким, чтобы клиент загрузил его целиком. Чтобы увидеть поля ресурса, что означает каждое и какие операторы оно принимает, агент вызывает `oneuptime_describe_resource` с ресурсом или одним из его инструментов, например `Incident` или `list_incidents`.

Остальные инструменты `list_`, для инцидентов, мониторов и любых других видов записей, сортируют так же, как API: поле принимает направление или `{ "direction": "DESC", "nulls": "LAST" }`, чтобы поставить записи без значения в нём в конец, а связь с одной записью сортирует по полю записи, которую она называет, как в `{ "incidentSeverity": { "order": "ASC" } }`. `oneuptime_describe_resource` отмечает каждую такую связь как `sort` и называет поля, по которым она сортирует, в `sortBy`.

## Выбор полей и пагинация

Инструменты `get_` и `list_` принимают необязательный массив `select` с именами полей. По умолчанию возвращаются все читаемые поля, кроме тяжёлых (столбцы JSON, очень длинного текста и HTML), которые нужно запрашивать в `select`. Состояние, статус или уровень серьёзности возвращается со своим названием рядом с ID: `currentIncidentState` инцидента — в виде `{"_id": ..., "name": "Resolved", "isResolvedState": true}`, его `incidentSeverity` — со своим `name`, состояние и уровень серьёзности оповещения — так же, а `currentMonitorStatus` монитора — с указанием, работает ли он или недоступен. Поэтому агент уже по одному `list_incidents` может сказать, какие инциденты ещё открыты и насколько серьёзен каждый из них.

Инструменты перечисления листают с помощью `limit` (по умолчанию 10, не больше 100) и `skip`, и каждый ответ перечисления точно сообщает, что он вернул:

```json
{
  "returnedCount": 10,
  "totalCount": 42,
  "skip": 0,
  "limit": 10,
  "hasMore": true,
  "data": ["..."]
}
```

## Примеры использования

### Повседневные вопросы

```text
"What's the current status of all my monitors?"
"Show me incidents from the last 24 hours"
"List the teams in this project"
"Show me our on-call policies"
```

### Мониторы и инциденты

```text
"Create a new website monitor for https://example.com that checks every 5 minutes"
"Set up an API monitor for https://api.example.com/health with a 30-second timeout"
"Disable the monitor for staging.example.com while we're doing maintenance"
"Create a high-priority incident for the database outage affecting user authentication"
"Add a note to incident #123 saying 'Database connection restored, monitoring for stability'"
"Mark incident #456 as resolved"
```

### Страницы статуса

```text
"Update our status page to show 'Investigating Payment Issues' for the payment service"
"Create a status page announcement about scheduled maintenance this weekend"
```

### Запросы к публичным страницам статуса (API-ключ не нужен)

Они работают без учётных данных, только с инструментами публичных страниц статуса:

```text
"What's the current status of status.example.com?"
"Show me recent incidents from the OneUptime status page"
"Are there any maintenance events on status.acme.com?"
"Get the latest announcements from my public status page with ID abc123-..."
```

### Несколько шагов сразу

```text
"Create a scheduled maintenance window for Saturday 2-4 AM, disable all monitors for api.example.com during that time, and update the status page"
"Show me all monitors that have been down in the last hour, create incidents for any that don't already have one"
```

## Права API-ключей

| Что делает агент | Выбрать в **Доступ** |
| --- | --- |
| Только читает | **Зритель** или добавьте права на чтение на странице ключа |
| Ещё и создаёт, обновляет и удаляет | **Администратор проекта** или добавьте роль Администратор проекта на странице ключа |

Давайте каждому ключу минимум того, что ему нужно, регулярно меняйте ключи, держите отдельный ключ для каждого окружения и следите в OneUptime за тем, что делает каждый ключ.

## Настройка при собственном хостинге

Вход работает на собственном экземпляре сразу. Его меняют две настройки:

| Переменная окружения | Значение Helm | Что делает |
| --- | --- | --- |
| `DISABLE_MCP_OAUTH` | `mcpOAuth.disabled` | Задайте `true`, чтобы выключить вход. Конечные точки OAuth перестают обслуживаться, и MCP-сервер принимает только API-ключи. Ничего не удаляется; подключённые клиенты снова работают, когда вход включают обратно. |
| `DISABLE_MCP_OAUTH_CLIENT_ID_METADATA_DOCUMENTS` | `mcpOAuth.disableClientIdMetadataDocuments` | Задайте `true` на экземпляре, у которого нет доступа в интернет. Клиент может назвать себя URL, который загружает OneUptime; с этой настройкой клиенты вместо этого регистрируются прямо на вашем экземпляре, и исходящие запросы не нужны. |

Если перед OneUptime стоит ваш собственный обратный прокси, перенаправляйте `/.well-known/oauth-protected-resource` и `/.well-known/oauth-authorization-server` (и всё, что под ними) в OneUptime вместе с `/mcp`. Встроенный ingress уже это делает.

Сервер строит каждый URL OAuth из настроек `HOST` и `HTTP_PROTOCOL`, поэтому они должны совпадать с адресом, по которому люди заходят на ваш экземпляр.

## Устранение неполадок

### Проблемы со входом

- **Клиент никогда не просит меня войти**: возможно, клиент не поддерживает авторизацию MCP или настроен с заголовком API-ключа, который имеет приоритет. Уберите заголовок, чтобы входить вместо этого.
- **Мой проект неактивен на странице авторизации**: страница объясняет причину рядом с названием проекта: тариф проекта не включает подключение MCP-клиентов, проект требует SSO, а этот браузер не входил в него через SSO, или вашей команде запрещено подключать клиентов.
- **Инструмент отклоняется как "read-only"**: клиент был авторизован только для чтения. Подключите его снова и выберите **Чтение и запись**.
- **Клиент перестал работать**: его отключили, он не использовался 30 дней, вас удалили из проекта, или вход через SSO в проекте истёк или его провайдера отключили. Подключите его снова.
- **Собственный хостинг — клиент говорит, что не может найти сервер авторизации**: проверьте, что `HOST` и `HTTP_PROTOCOL` совпадают с вашим публичным адресом и что ваш прокси перенаправляет пути `/.well-known/oauth-*`.

### Ошибки прав

API-ключу, или вашей собственной учётной записи для клиента, который вошёл, нужны правильные права: на чтение, чтобы перечислять записи, на запись, чтобы создавать и обновлять их, и на удаление, чтобы удалять их.

### Проблемы с подключением

Проверьте, что адрес OneUptime правильный и доступен, что API-ключ действителен и что конечная точка проверки работоспособности отвечает (см. [Доступные конечные точки](#доступные-конечные-точки)).

### Недействительный API-ключ

- Проверьте API-ключ в настройках OneUptime, без лишних пробелов или символов
- Проверьте, что срок действия ключа не истёк
- В OneUptime Cloud ответ `402` о том, что API-ключам нужен тариф Growth, означает, что проект ниже него: повысьте тариф проекта в **Настройки проекта → Биллинг и счета → Биллинг**, и тот же ключ снова заработает

### Ошибки сессий

MCP-сервер не хранит состояние: он не выдаёт и не отслеживает идентификаторы сессий, поэтому каждый запрос работает с любой репликой. Клиент, который отправляет заголовок `mcp-session-id` от более старой версии сервера, может его не указывать; он игнорируется. Обновите старую конфигурацию клиента, которая ожидает, что сервер вернёт идентификатор сессии.

## Доступные ресурсы

| Область | Записи с инструментами создания, получения, перечисления, обновления, удаления и подсчёта |
| --- | --- |
| Мониторинг | Monitor, Monitor Status, Monitor Status Event |
| Инциденты | Incident, Incident State, Incident Severity, Incident State Timeline, Incident Public Note, Incident Internal Note, Incident Alert, Postmortem Action Item, Postmortem Comment, Postmortem Status, Postmortem Version |
| Оповещения | Alert, Alert State, Alert Severity, Alert State Timeline, Alert Internal Note |
| Страницы статуса | Status Page, Status Page Announcement |
| Плановое обслуживание | Maintenance Event, Scheduled Maintenance State, Scheduled Maintenance State Timeline |
| Команды и дежурства | Team, On-Call Policy, On-Call Schedule |
| Метки | Label |
| Сервисы, SLO и хосты | Service, Service Level Objective, Host |
| Рабочие процессы и ранбуки | Workflow, Runbook |
| Безопасность | Security Case, Security Case Evidence, Security Case Note, Security Case Priority, Security Case Status, Security Case Task, Security Detection, Security Playbook |
| Безопасность данных | Data Store, Data Store Finding, Data Store Access Entry, Data Security Identity, Data Flow, Data Security Issue, Data Security Scan, Data Security Setting, Check Setting, Compliance Setting, Custom Data Type, Residency Rule |
| Наблюдаемость данных | Data Asset, Data Check, Data Observability Setting, Data Pipeline, Data Product, Data Reconciliation, BI Tool, BI Dashboard, Warehouse Job |
| Облако | Cloud Budget, Cloud Cost Group, Cloud Cost Line Item, Cloud Cost Report, Cloud Cost View, Required Tag |

| Область | Телеметрия только с инструментами перечисления и подсчёта |
| --- | --- |
| Наблюдаемость | Log, Metric, Span, Exception Instance, Monitor Log |
| Безопасность | Security Event, Threat Intel Indicator |
| Изменения и затраты | Change Event, Kubernetes Cost Allocation |

Инструменты названы в snake case: `create_incident`, `get_incident`, `list_incidents`, `update_incident`, `delete_incident` и `count_incidents`, или `list_logs` и `count_spans` для телеметрии. `create_incident` и `create_alert` также принимают `ownerUsers` и `ownerTeams`: идентификаторы пользователей и команд, которым запись принадлежит с самого начала и которые узнают о её создании.

## Дальнейшие шаги

:::cards
- [Спросить ИИ](/docs/ai/ask-ai): Спросите о своём проекте прямо в OneUptime.
- [Справочник API OneUptime](/docs/api-reference/api-reference): REST API, стоящий за каждым инструментом.
- [Права доступа](/docs/permissions/index): Что может роль, команда или API-ключ.
:::
