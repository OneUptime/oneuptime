# Локальная разработка

Запустите OneUptime из исходного кода на своём компьютере, чтобы работать над ним. Стек разработки собирает каждый сервис из вашей рабочей копии. Чтобы увидеть изменение, соберите заново образ сервиса, к которому оно относится.

Чтобы запустить выпущенную версию, используйте [Docker Compose](/docs/installation/docker-compose).

## Как работает стек разработки

`npm run dev` готовит вашу рабочую копию, затем запускает стек, описанный в `Scripts/Dev/docker-compose.dev.yml`:

```mermaid title="Что делает npm run dev"
flowchart TB
    Dev["npm run dev"] --> Mode["Перевести config.env в режим разработки"]
    Mode --> Prep["Подготовить инструменты и Dockerfile"]
    Prep --> Build["Собрать недостающие образы"]
    Build --> Run["Запустить контейнеры"]
    Src["Ваш исходный код"] -.->|"скопирован в"| Build
    Run --> Change["После изменения пересобрать его образ"]
```

| Этап | Что происходит |
| --- | --- |
| Переход в режим разработки | Устанавливает `ENVIRONMENT=development` в `config.env`. |
| Подготовка | Запрашивает пароль sudo, устанавливает недостающие инструменты (Git, curl, Node.js, Docker, gomplate, ts-node), выполняет `git pull` в текущей ветке, добавляет в `config.env` новые параметры из `config.example.env` и превращает каждый `Dockerfile.tpl` в `Dockerfile`. |
| Сборка | Собирает из исходного кода образ для каждого сервиса, у которого его ещё нет. Первая сборка занимает время. |
| Запуск | Запускает контейнеры. Каждый выполняет код, из которого собран его образ. |
| После изменения | Само ничего не перезагружается: соберите заново образ изменённого сервиса, как описано в разделе [Работа с кодом](#работа-с-кодом). |

Если в репозитории есть папка `ee/`, App загружает из неё Enterprise Edition. Установите `ONEUPTIME_EDITION=community` в `config.env`, чтобы запустить Community Edition.

## Перед началом

| Что нужно | Примечания |
| --- | --- |
| **Docker** | Docker Desktop в macOS и Windows или Docker Engine с плагином Docker Compose v2 в Linux. |
| **Node.js 26 или новее и npm** | Версия, которую требует `package.json` репозитория и которую использует CI. |
| **Git** | Чтобы клонировать репозиторий. |
| **Доступ sudo** | `npm run dev` запрашивает пароль, прежде чем что-либо устанавливать. |
| **Свободные порты 80 и 443** | Стек обслуживает OneUptime по адресу `http://localhost` (порт 80) и HTTPS на порту 443. |

## Запуск стека разработки

:::steps
### Клонируйте репозиторий

```bash
git clone https://github.com/OneUptime/oneuptime.git
cd oneuptime
```

### Создайте config.env

```bash
cp config.example.env config.env
```

Значения из примера подходят для разработки как есть. Их можно изменить, но это не обязательно.

### Запустите стек

```bash
npm run dev
```

Команда запрашивает пароль sudo, затем собирает образы и запускает контейнеры в фоне. Следите за запуском App с помощью `docker logs -f oneuptime-app-1`.

### Откройте OneUptime

Откройте ссылку для регистрации, которую App записывает в свой журнал при запуске, в строке, начинающейся с `Create the admin account at`, и зарегистрируйтесь. Создать первую учётную запись может только ссылка с токеном настройки из `config.env`. Первая учётная запись становится мастер-администратором, который может открыть Admin Dashboard по адресу `http://localhost/admin`.
:::

## Работа с кодом

Контейнеры выполняют код, из которого собраны их образы, поэтому сохранение файла пока ничего не меняет. Соберите заново образ, к которому относится ваше изменение, и запустите его контейнер заново:

| Вы изменили | Где | Команда |
| --- | --- | --- |
| Сервер | `rust/`, `ee/Rust/` | `npm run build --services=app && npm run dev --services=app` |
| Панель или страницы статуса | `packages/App/FeatureSet/`, `packages/Common/` | `npm run build --services=app && npm run dev --services=app` |
| Эту документацию | `packages/App/FeatureSet/Docs/Content/` | `npm run build --services=app && npm run dev --services=app` |
| Главную страницу | `packages/Home/` | `npm run build --services=home && npm run dev --services=home` |

Любой другой сервис называйте так, как он назван в `Scripts/Dev/docker-compose.dev.yml`, например `probe-1`. Только `test-server` подхватывает изменение при сохранении: его исходный код смонтирован в его контейнер.

Прежде чем открывать pull request, проверьте изменение на своём компьютере, вне контейнеров. Для этого один раз установите зависимости: выполните `npm install` в корне репозитория (для ESLint), а затем `npm run install-modules`, который удаляет и заново устанавливает `node_modules` каждого пакета и занимает время.

:::steps
### Скомпилируйте изменённое

Запустите компилятор в каждом изменённом пакете, например в App:

```bash
cd packages/App
npm run compile
```

### Проверьте линтером только свои файлы

Из корня репозитория проверьте линтером файлы, которые изменила ваша ветка, и исправьте то, что ESLint может исправить:

```bash
npm run fix-lint:changed
```

Команда берёт каждый файл, который отличается от `origin/main`, закоммичен он или нет, и запускает ESLint по одному разу для каждого проекта TypeScript, к которому относятся эти файлы: одному `npx eslint` по файлам нескольких пакетов не хватает памяти. Чтобы так же проверить другие файлы, укажите их после `--`:

```bash
node Scripts/Lint/LintByProject.js --fix -- packages/App/path/to/File.ts
```

Не используйте `npm run lint` и `npm run fix-lint`: они проверяют весь репозиторий.

### Запустите тесты, покрывающие изменение

Из пакета запускайте нужные файлы тестов, а не весь набор:

```bash
cd packages/App
npx jest Tests/path/to/YourChange.test.ts
```
:::

### Сборка сервера на Rust

Сервер написан на Rust: его крейты находятся в `rust/`, а крейты Enterprise Edition — в `ee/Rust/`. Стек разработки собирает его из вашей рабочей копии в Linux-контейнере (`rust/Dockerfile.app`), в том числе на macOS.

Чтобы собрать его с помощью `cargo` вне контейнеров, используйте Linux. В Debian или Ubuntu установите `build-essential`, `pkg-config` и `libssl-dev`, а также Rust через rustup, который берёт версию из `rust/rust-toolchain.toml`. На macOS запускайте `cargo` в виртуальной машине Linux или в Linux-контейнере: нативная сборка `cargo build` на macOS пока не работает ([#14564](https://github.com/OneUptime/oneuptime/issues/14564)).

```bash
cd rust
cargo build -p oneuptime
```

### Миграции баз данных

[Database migrations](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/Docs/migrations/README.md) в репозитории объясняет, как написать миграцию и что нужно предыдущему выпуску, чтобы продолжать работать. Коротко:

| База данных | Как добавить миграцию |
| --- | --- |
| PostgreSQL | В `rust/` выполните `cargo run --bin oneuptime -- generate schema-unpack` и измените схему, которую запишет команда. Верните её с помощью `generate schema-pack`, затем выполните `generate all`, обе тем же способом. Запишите инструкции в `rust/crates/ou-db-pg/migrations/<timestamp>-<Name>.sql` и укажите файл в `rust_schema_migrations()` в `rust/crates/ou-db-pg/src/release.rs`: он не выполняется, пока не указан там. |
| ClickHouse | Добавьте запись в `BUILTIN_CLICKHOUSE_MIGRATIONS` в `rust/crates/ou-db-ch/src/schema.rs` по образцу существующих. |

## Справочник

### Команды

Выполняйте их из корня репозитория.

| Задача | Команда |
| --- | --- |
| Запустить стек или применить изменения `config.env` | `npm run dev` |
| Увидеть изменение в одном сервисе, например `app` | `npm run build --services=app && npm run dev --services=app` |
| Пересобрать все образы после изменения зависимостей | `npm run build`, затем `npm run dev` |
| Пересобрать образы с нуля | `npm run force-build-dev`, затем `npm run dev` |
| Показать запущенные контейнеры | `docker ps` |
| Следить за журналами одного сервиса | `docker logs -f oneuptime-app-1` |
| Остановить стек и удалить его контейнеры | `npm run down` |

`npm run down` сохраняет ваши данные: тома PostgreSQL и ClickHouse остаются.

### Порты

Стек разработки публикует хранилища данных, чтобы вы могли подключаться к ним своими инструментами. Пароли находятся в `config.env`.

| Сервис | Адрес | Вход |
| --- | --- | --- |
| OneUptime | `http://localhost` | Учётная запись, которую вы создали |
| PostgreSQL | `localhost:5400` | Пользователь `postgres`, база `oneuptimedb`, пароль `DATABASE_PASSWORD` |
| ClickHouse | `localhost:8189` (HTTP), `localhost:9034` (нативный) | Пользователь `default`, база `oneuptime`, пароль `CLICKHOUSE_PASSWORD` |
| Valkey | `localhost:6310` | Пароль `VALKEY_PASSWORD` |

## Устранение неполадок

:::details npm run dev останавливается на git pull
`npm run dev` выполняет `git pull` в текущей ветке перед сборкой. Git отказывается в ветке без upstream или если pull перезапишет ваши незакоммиченные изменения. Задайте upstream ветки (например, отправив её командой `git push -u origin <branch>`) или закоммитьте работу, затем снова выполните `npm run dev`.
:::

:::details npm run dev останавливается при установке инструмента
Установите этот инструмент сами, например gomplate или ts-node, и снова выполните `npm run dev`: уже установленные инструменты он пропускает.
:::

:::details Сервис падает после изменения его зависимостей
В образах всё ещё старые зависимости. Пересоберите их командой `npm run build`, затем снова запустите стек командой `npm run dev`. Если этого мало, пересоберите с нуля командой `npm run force-build-dev`.
:::

:::details Порт 80 или 443 уже занят
Порт занимает другая программа на вашем компьютере, часто локальный веб-сервер. Остановите её, затем снова выполните `npm run dev`.
:::

## Дальнейшие шаги

:::cards
- [Архитектура самостоятельно размещённой установки](/docs/self-hosted/architecture): Как устроены сервисы, которые вы только что запустили.
- [Docker Compose](/docs/installation/docker-compose): Запуск выпущенной версии на сервере.
- [Справочник API](/docs/api-reference/api-reference): Вызов API вашего локального экземпляра.
:::
