# مرجع دستورها

همهٔ دستورهای CLI `oneuptime`، با آرگومان‌ها، گزینه‌ها و مقادیر پیش‌فرضشان. برای دیدن همین‌ها در ترمینال، `--help` را به هر دستوری اضافه کنید.

:::cards
- [گزینه‌های سراسری](#گزینههای-سراسری): گزینه‌هایی که هر دستور می‌پذیرد.
- [ورود و زمینه‌ها](#ورود-و-زمینهها): login و دستورهای context.
- [دستورهای منبع](#دستورهای-منابع): عملیات، فیلدها و کنش‌های هر منبع.
- [دستورهای دیگر](#دستورهای-دیگر): deploy، dbt upload، dsym upload، data-checks apply، whoami، resources، version و help.
:::

## دستورها

```mermaid title="دستورهای CLI oneuptime"
flowchart LR
    O["oneuptime"] --> L["login"]
    O --> C["context"]
    C --> C1["list<br/>use<br/>current<br/>delete"]
    O --> R["incident، monitor<br/>و هر منبع دیگر"]
    R --> R1["list<br/>get<br/>create<br/>update<br/>delete<br/>count<br/>count-by-group<br/>fields"]
    R --> R2["acknowledge<br/>resolve<br/>start<br/>end<br/>add-note"]
    O --> D["dbt"]
    D --> D1["upload"]
    O --> S["dsym"]
    S --> S1["upload"]
    O --> U["deploy<br/>whoami<br/>resources<br/>version<br/>help"]
```

## گزینه‌های سراسری

| گزینه | چه می‌کند | پیش‌فرض |
| --- | --- | --- |
| `--api-key <key>` | کلید API برای همین دستور | `ONEUPTIME_API_KEY`، سپس کلید زمینه |
| `--url <url>` | نشانی OneUptime شما برای همین دستور | `ONEUPTIME_URL`، سپس URL زمینه |
| `--context <name>` | زمینهٔ ذخیره‌شده‌ای که این دستور به کار می‌برد | زمینهٔ فعلی |
| `-o, --output <format>` | `json`، `table`، `wide` یا `yaml` | `table` در ترمینال، `json` در پایپ |
| `--json` | همان `-o json` | |
| `-q, --quiet` | فقط شناسه‌های منبع را چاپ می‌کند، هر خط یک شناسه | |
| `--no-color` | بدون رنگ چاپ می‌کند | رنگی، مگر این‌که `NO_COLOR` تنظیم شده باشد |
| `-V, --version` | نسخهٔ CLI را چاپ می‌کند | |
| `-h, --help` | راهنمای یک دستور را نشان می‌دهد | |

گزینه‌ها پیش یا پس از دستور می‌آیند: `oneuptime --context staging incident list` و `oneuptime incident list --context staging` یک کار را انجام می‌دهند.

هر دستوری `-o` و `--json` را می‌پذیرد، پس جدول‌های زیر آن‌ها را نمی‌آورند. دستوری که پاسخش یک جمله است، مانند `delete`، آن جمله را چاپ می‌کند مگر این‌که `-o json` یا `--json` JSON بخواهد: [قالب‌های خروجی](/docs/cli/output-formats#json) را ببینید.

## ورود و زمینه‌ها

### `oneuptime login`

یک کلید API و یک نشانی را راستی‌آزمایی و به‌عنوان زمینه ذخیره می‌کند و آن را فعال می‌سازد. [ورود](/docs/cli/authentication#ورود) را ببینید.

```bash
oneuptime login [api-key] [instance-url] [--context-name <name>] [--api-key-stdin] [--skip-verify]
```

| آرگومان یا گزینه | الزامی | چیست | پیش‌فرض |
| --- | --- | --- | --- |
| `[api-key]` | خیر | یک کلید API از پروژهٔ شما (در صورت حذف، پرسیده می‌شود) | |
| `[instance-url]` | خیر | نشانی OneUptime شما، مانند `https://oneuptime.com` | |
| `--context-name <name>` | خیر | نامی که زمینه با آن ذخیره می‌شود | `default` |
| `--api-key-stdin` | خیر | خواندن کلید API از ورودی استاندارد | |
| `--skip-verify` | خیر | ذخیرهٔ اطلاعات ورود بدون اعتبارسنجی در برابر OneUptime | |

### `oneuptime context list`

زمینه‌های ذخیره‌شده را فهرست می‌کند؛ `*` زمینهٔ فعلی را نشان می‌دهد. کلیدهای API هرگز فهرست نمی‌شوند: JSON برای هر زمینه `name`، `apiUrl` و `isCurrent` را می‌دهد.

```bash
oneuptime context list
```

### `oneuptime context use`

یک زمینهٔ ذخیره‌شده را زمینهٔ فعلی می‌کند.

```bash
oneuptime context use <name>
```

| آرگومان | الزامی | چیست |
| --- | --- | --- |
| `<name>` | بله | نام یک زمینهٔ ذخیره‌شده |

### `oneuptime context current`

نام و URL زمینهٔ فعلی را نشان می‌دهد، و کلید API آن را با پنهان بودن همهٔ نویسه‌ها جز چهار نویسهٔ اول و چهار نویسهٔ آخر.

```bash
oneuptime context current
```

### `oneuptime context delete`

یک زمینهٔ ذخیره‌شده را حذف می‌کند. اگر زمینهٔ فعلی بود، نخستین زمینهٔ باقی‌مانده زمینهٔ فعلی می‌شود.

```bash
oneuptime context delete <name>
```

| آرگومان | الزامی | چیست |
| --- | --- | --- |
| `<name>` | بله | نام یک زمینهٔ ذخیره‌شده |

## دستورهای منابع

`<resource>` دستور یک نوع رکورد است، از جدول [منابع](#منابع)، مانند `incident` یا `monitor`. یک منبع عملیاتی را دارد که API برای آن می‌پذیرد، بیشترشان هر هفت عملیات را، و `oneuptime <resource> --help` عملیات خود آن را فهرست می‌کند. برای نمونه‌ها [عملیات روی منابع](/docs/cli/resource-operations) را ببینید.

### `oneuptime <resource> list`

رکوردها را فهرست می‌کند، تازه‌ترین‌ها در ابتدا. برچسب‌ها در عوض به ترتیب نام فهرست می‌شوند، برچسب‌های شماره‌دار اول (`2. Team` پیش از `10. Owner`). رکوردهایی که با کشیدن مرتب می‌کنید، مانند وضعیت‌های حادثه، به همان ترتیب فهرست می‌شوند.

```bash
oneuptime <resource> list [--query <json>] [--limit <n>] [--skip <n>] [--sort <json>] [--fields <names>] [--all]
```

| گزینه | چه می‌کند | پیش‌فرض |
| --- | --- | --- |
| `--query <json>` | یک فیلتر، به‌صورت JSON | هر رکوردی که کلید می‌تواند بخواند |
| `--limit <n>` | بیشترین تعداد رکوردهای برگشتی، تا ۱۰٬۰۰۰ | `10` |
| `--skip <n>` | چند رکورد اول نادیده گرفته شوند | `0` |
| `--sort <json>` | ترتیب، به‌صورت JSON: `{"<field>":"ASC"}` یا `{"<field>":"DESC"}` | تازه‌ترین‌ها در ابتدا |
| `--fields <names>` | فیلدهایی که برگردانده می‌شوند، جداشده با ویرگول؛ فیلدی از یک رکورد مرتبط پس از یک نقطه، مانند `currentIncidentState.name` | هر فیلدی که کلید می‌تواند بخواند |
| `--all` | همهٔ رکوردهای منطبق، هر بار ۱۰۰ رکورد، تا ۱۰۰٬۰۰۰، به جای `--limit` و `--skip`. فقط برای رکوردها: تله‌متری `--all` ندارد | |

### `oneuptime <resource> get`

یک رکورد را می‌خواند.

```bash
oneuptime <resource> get <id> [--fields <names>]
```

| آرگومان یا گزینه | الزامی | چیست |
| --- | --- | --- |
| `<id>` | بله | شناسهٔ رکورد، یک UUID |
| `--fields <names>` | خیر | فیلدهایی که برگردانده می‌شوند، جداشده با ویرگول. پیش‌فرض: هر فیلدی که کلید می‌تواند بخواند |

### `oneuptime <resource> create`

یک رکورد می‌سازد و آن را چاپ می‌کند.

```bash
oneuptime <resource> create [--<field> <value>]... [--data <json>] [--file <path>]
```

| گزینه | الزامی | چیست |
| --- | --- | --- |
| `--<field> <value>` | فیلدهایی که ساختن باید بدهد | مقدار یک فیلد: `--title <text>`، `--incident-severity-id <id>`، `--labels <ids>`. `oneuptime <resource> create --help` آن‌ها را فهرست می‌کند. فقط برای رکوردها |
| `--data <json>` | خیر | رکورد، به‌صورت JSON |
| `--file <path>` | خیر | یک فایل JSON که رکورد را در خود دارد. اگر همراه با `--data` داده شود، فایل به کار می‌رود |

پرچم‌ها روی `--data` یا `--file` اعمال می‌شوند. فیلدی که یک نفر را با شناسهٔ کاربری نام می‌برد، پرچمی هم دارد که او را با نشانی ایمیل نام می‌برد: `--user-email` در کنار `--user-id`.

### `oneuptime <resource> update`

فیلدهایی را که می‌دهید تغییر می‌دهد.

```bash
oneuptime <resource> update <id> [--<field> <value>]... [--data <json>] [--file <path>]
```

| آرگومان یا گزینه | الزامی | چیست |
| --- | --- | --- |
| `<id>` | بله | شناسهٔ رکورد |
| `--<field> <value>` | خیر | فیلدی که باید تغییر کند: `oneuptime <resource> update --help` آن‌ها را فهرست می‌کند. فقط برای رکوردها |
| `--data <json>` | خیر | فیلدهایی که باید تغییر کنند، به‌صورت JSON |
| `--file <path>` | خیر | یک فایل JSON که فیلدهای در حال تغییر را در خود دارد. اگر همراه با `--data` داده شود، فایل به کار می‌رود |

### `oneuptime <resource> delete`

یک رکورد را حذف می‌کند. در ترمینال تأیید می‌خواهد و در حالت غیرتعاملی به `--force` یا `-y` نیاز دارد.

```bash
oneuptime <resource> delete <id> [--force] [-y, --yes] [--workflows-run-as <value>] [--workflows-run-as-custom-role-id <id>]
```

| آرگومان یا گزینه | الزامی | چیست |
| --- | --- | --- |
| `<id>` | بله | شناسهٔ رکورد |
| `--force` | خیر | رد کردن تأیید (در حالت غیرتعاملی الزامی است) |
| `-y, --yes` | خیر | رد کردن تأیید (نام مستعار `--force`) |
| `--workflows-run-as <value>` | خیر | فقط نقش‌های سفارشی: گردش‌های کاری‌ای که به‌عنوان این نقش اجرا می‌شوند، پس از حذف آن به چه عنوانی اجرا شوند، `Default` یا `CustomRole`. نقشی که گردش‌های کاری به‌عنوان آن اجرا می‌شوند فقط با این پرچم حذف می‌شود |
| `--workflows-run-as-custom-role-id <id>` | خیر | فقط نقش‌های سفارشی: همراه با `--workflows-run-as CustomRole`، نقش سفارشی دیگری که به‌عنوان آن اجرا شوند |

### `oneuptime <resource> count`

رکوردها را می‌شمارد و عدد را چاپ می‌کند.

```bash
oneuptime <resource> count [--query <json>]
```

| گزینه | الزامی | چیست |
| --- | --- | --- |
| `--query <json>` | خیر | یک فیلتر، به‌صورت JSON. بدون آن، هر رکوردی که کلید می‌تواند بخواند |

### `oneuptime <resource> count-by-group`

رکوردها را بر اساس مقدارهای یک تا سه فیلد می‌شمارد و برای هر مقدار یک ردیف با تعدادش چاپ می‌کند، بزرگ‌ترها اول، تا ۱٬۰۰۰ ردیف.

```bash
oneuptime <resource> count-by-group --group-by <fields> [--query <json>]
```

| گزینه | الزامی | چیست |
| --- | --- | --- |
| `--group-by <fields>` | بله | یک تا سه فیلد که با ویرگول از هم جدا می‌شوند، مانند `currentIncidentStateId`. `oneuptime <resource> count-by-group --help` فیلدهایی را که یک منبع بر اساس آن‌ها گروه‌بندی می‌شود فهرست می‌کند |
| `--query <json>` | خیر | یک فیلتر، به‌صورت JSON. بدون آن، هر رکوردی که کلید می‌تواند بخواند |

### `oneuptime <resource> fields`

فیلدهای منبع را فهرست می‌کند: هر کدام برای چیست، نوعش، این‌که ساختن باید آن را بدهد یا نه، و پرچمی که آن را تنظیم می‌کند. آن‌ها را از خود CLI می‌خواند، بدون کلید API و بدون درخواست.

```bash
oneuptime <resource> fields
```

### `oneuptime <resource> acknowledge`

یک حادثه، یک هشدار یا اپیزودی از یکی از آن‌ها را، همان‌طور که دکمهٔ داشبورد می‌کند، به وضعیت تأییدشدهٔ پروژهٔ شما می‌برد. رکوردی که از پیش تأیید شده یا فراتر از آن است، همان‌طور که هست می‌ماند.

```bash
oneuptime <resource> acknowledge <id>
```

| آرگومان | الزامی | چیست |
| --- | --- | --- |
| `<id>` | بله | شناسهٔ رکورد |

### `oneuptime <resource> resolve`

یک حادثه، یک هشدار یا اپیزودی از یکی از آن‌ها را به وضعیت حل‌شدهٔ پروژهٔ شما می‌برد.

```bash
oneuptime <resource> resolve <id>
```

| آرگومان | الزامی | چیست |
| --- | --- | --- |
| `<id>` | بله | شناسهٔ رکورد |

### `oneuptime <resource> start`

یک رویداد تعمیر و نگهداری را به وضعیت در جریانِ پروژهٔ شما می‌برد.

```bash
oneuptime <resource> start <id>
```

| آرگومان | الزامی | چیست |
| --- | --- | --- |
| `<id>` | بله | شناسهٔ رویداد |

### `oneuptime <resource> end`

یک رویداد تعمیر و نگهداری را به وضعیت پایان‌یافتهٔ پروژهٔ شما می‌برد.

```bash
oneuptime <resource> end <id>
```

| آرگومان | الزامی | چیست |
| --- | --- | --- |
| `<id>` | بله | شناسهٔ رویداد |

### `oneuptime <resource> add-note`

به یک حادثه، یک هشدار، اپیزودی از یکی از آن‌ها یا یک رویداد تعمیر و نگهداری یادداشتی اضافه می‌کند.

```bash
oneuptime <resource> add-note <id> --note <markdown> [--public]
```

| آرگومان یا گزینه | الزامی | چیست |
| --- | --- | --- |
| `<id>` | بله | شناسهٔ رکورد |
| `--note <markdown>` | بله | یادداشت، به Markdown |
| `--public` | خیر | آن را روی صفحه‌های وضعیت رکورد منتشر می‌کند، جایی که مشترکانش باخبر می‌شوند. فقط حادثه‌ها، اپیزودهایشان و تعمیر و نگهداری زمان‌بندی‌شده |

### `oneuptime <resource> breakdown`

فقط `cloud-cost`. هزینهٔ ابرها در یک دوره، تفکیک‌شده همان‌طور که **ابر** > **مخارج** > **هزینه‌ها** تفکیکش می‌کند، با دورهٔ قبل کنار هر سطر: بر اساس سرویس، منطقه، حساب، منبع، محیط بسترهای برنامه، برنامه، مقدار یک تگ یا گروه‌های یک نمای هزینه. همان‌طور می‌خواند که کلید اجازهٔ خواندن هزینه‌ها را دارد. [گزارش‌ها و خروجی‌ها](/docs/telemetry/cloud-costs#گزارشها-و-خروجیها) را ببینید.

```bash
oneuptime <resource> breakdown [--by <dimension>] [--tag-key <key>] [--view <id>] [--period <period>] [--start-date <date>] [--end-date <date>] [--account <id...>] [--currency <code>] [--basis <basis>] [--no-compare] [--csv]
```

| گزینه | الزامی | چیست | پیش‌فرض |
| --- | --- | --- | --- |
| `--by <dimension>` | خیر | بر چه اساسی مخارج تفکیک شود: `service`، `region`، `account`، `resource`، `environment`، `app`، `tag` یا `group` | `service` |
| `--tag-key <key>` | با `--by tag` | تگی که مخارج بر اساس مقدارهایش تفکیک می‌شود، مانند `team` | |
| `--view <id>` | با `--by group` | نمای هزینه‌ای که مخارج بر اساس گروه‌هایش تفکیک می‌شود | |
| `--period <period>` | خیر | روزهایی که خوانده می‌شوند: `this-month`، `last-month`، `last-week` یا `last-30-days`، بر پایهٔ تقویم UTC | `this-month` |
| `--start-date <date>` | خیر | روز نخست، مانند `2026-11-01`، به جای `--period` | |
| `--end-date <date>` | خیر | روز آخر، مانند `2026-11-30`، همراه با `--start-date` | |
| `--account <id...>` | خیر | فقط هزینه‌های این حساب ابری؛ برای چند حساب تکرارش کنید | همهٔ حساب‌ها |
| `--currency <code>` | خیر | ارز، مانند `USD` | ارزی که بیشتر حساب‌های شما با آن صورت‌حساب می‌شوند |
| `--basis <basis>` | خیر | مبنای هزینه: `billed`، `amortized` یا `net` | مبنای پروژه |
| `--no-compare` | خیر | دورهٔ قبل را کنار می‌گذارد | |
| `--csv` | خیر | همان CSV را چاپ می‌کند که **دانلود CSV** در صفحهٔ «هزینه‌ها» می‌دهد | |

### `oneuptime <resource> export`

فقط `cloud-cost`. همهٔ هزینه‌های یک دوره به‌صورت یک فایل FOCUS 1.2، برای ابزارهای مالی‌ای که FOCUS می‌خوانند. هر بار حداکثر ۹۳ روز. [FOCUS](/docs/telemetry/cloud-costs#focus) را ببینید.

```bash
oneuptime <resource> export [--period <period>] [--start-date <date>] [--end-date <date>] [--account <id...>] [--file <path>]
```

| گزینه | الزامی | چیست | پیش‌فرض |
| --- | --- | --- | --- |
| `--period <period>` | خیر | روزهایی که خروجی گرفته می‌شوند: `this-month`، `last-month`، `last-week` یا `last-30-days` | `last-month` |
| `--start-date <date>` | خیر | روز نخست، مانند `2026-10-01`، به جای `--period` | |
| `--end-date <date>` | خیر | روز آخر، مانند `2026-12-31`، همراه با `--start-date` | |
| `--account <id...>` | خیر | فقط هزینه‌های این حساب ابری؛ برای چند حساب تکرارش کنید | همهٔ حساب‌ها |
| `--file <path>` | خیر | فایل را اینجا می‌نویسد | خروجی استاندارد |

### منابع

هر منبع API OneUptime یک دستور است، با عملیاتی که API برای آن می‌پذیرد، `fields`، و کنش‌های رکوردهایی که کنش دارند:

{{CLI_RESOURCE_COMMANDS}}

CLI همراه با OneUptime منتشر می‌شود، پس `oneuptime resources` دستورهای همان نسخه‌ای را که نصب کرده‌اید فهرست می‌کند.

### درخواست‌های API

هر عملیات یک درخواست به API است، با کلید در سرآیند `APIKey`. `<path>` مسیر API منبع است که `oneuptime resources` آن را می‌دهد: `/incident` برای `incident`، و `/on-call-duty-policy` برای `on-call-policy`.

| عملیات | درخواست | بدنه |
| --- | --- | --- |
| `list` | `POST /api/<path>/get-list` | `query`، `select`، `skip`، `limit` و `sort` |
| `get` | `POST /api/<path>/<id>/get-item` | `select` |
| `create` | `POST /api/<path>` | `{"data": ...}` |
| `update` | `PUT /api/<path>/<id>/` | `{"data": ...}` |
| `delete` | `DELETE /api/<path>/<id>/` | هیچ، یا `miscDataProps` با `--workflows-run-as` |
| `count` | `POST /api/<path>/count` | `query` |
| `count-by-group` | `POST /api/<path>/count-by-group` | `query` و `groupBy` |

یک کنش وضعیت‌های پروژهٔ شما و رکورد را می‌خواند، سپس همان‌طور که دکمهٔ داشبورد می‌کند، یک سطر در خط زمانی وضعیت رکورد می‌سازد: `acknowledge` روی یک حادثه یک `incident-state-timeline` می‌سازد. `add-note` یک `incident-internal-note` می‌سازد، یا با `--public` یک `incident-public-note`. یک پرچم ایمیل نخست اعضای تیم پروژه را که آن نشانی را دارند فهرست می‌کند. وقتی OneUptime فیلدی را که کلید نمی‌تواند بخواند رد کند، یک list یا یک get بدون آن دوباره می‌خواهد.

## دستورهای دیگر

### `oneuptime deploy`

یک استقرار، یا تغییری دیگر، را از یک خط لوله ثبت می‌کند: روی نمودارهای سرویس کشیده می‌شود و OneUptime AI هنگام بررسی یک حادثه آن را می‌خواند. با یک کلید دریافت دادهٔ تله‌متری می‌نویسد، نه با کلید API. [استقرارها و تغییرها](/docs/telemetry/change-events) را ببینید.

```bash
oneuptime deploy [--service <name>] [--service-version <version>] [--previous-version <version>] [--commit <sha>] [--repository <url>] [--branch <name>] [--pull-request <number>] [--environment <name>] [--title <title>] [--description <text>] [--type <type>] [--time <time>] [--attribute <key=value...>] [--ingestion-key <key>]
```

| گزینه | الزامی | چیست | پیش‌فرض |
| --- | --- | --- | --- |
| `--service <name>` | خیر | سرویسی که مستقر شد | یک تغییر در سطح کل پروژه |
| `--service-version <version>` | خیر | نسخهٔ مستقرشده | |
| `--previous-version <version>` | خیر | نسخه‌ای که جایگزینش شد | |
| `--commit <sha>` | خیر | کامیت مستقرشده | |
| `--repository <url>` | خیر | مخزنی که کامیت در آن است | |
| `--branch <name>` | خیر | شاخهٔ مستقرشده | |
| `--pull-request <number>` | خیر | Pull Request مستقرشده | |
| `--environment <name>` | خیر | محیطی که در آن مستقر شد | |
| `--title <title>` | خیر | عنوان تغییر؛ هر نوعی جز استقرار به آن نیاز دارد | `Deploy <version>` |
| `--description <text>` | خیر | جزئیات تغییر | |
| `--type <type>` | خیر | نوع تغییر، مانند `config-change` یا `rollback` | `deployment` |
| `--time <time>` | خیر | زمان رخ دادن آن، مانند `2026-10-19T10:00:00Z` | اکنون |
| `--attribute <key=value...>` | خیر | ویژگی‌های بیشتر، به‌صورت `key=value`، یک یا چند تا | |
| `--ingestion-key <key>` | خیر | یک کلید دریافت دادهٔ تله‌متری پروژه | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime dbt upload`

پس از یک ساخت، از CI یا یک جاب dbt Cloud، آرتیفکت‌های یک پروژهٔ dbt را به مشاهده‌پذیری داده می‌فرستد. مدل‌های آن همراه با تبارشان روی جدول‌هایی که می‌سازند نشان داده می‌شوند، آزمون‌های آن کنار بررسی‌های OneUptime نشان داده می‌شوند و می‌توانند هشدار ایجاد کنند، و هر ساخت یک اجرای خط لولهٔ پروژه است. `manifest.json` و `run_results.json` را از پوشهٔ هدف dbt می‌خواند، تنها آنچه را مشاهده‌پذیری داده از آن‌ها می‌خواند می‌فرستد، و با یک کلید دریافت دادهٔ تله‌متری می‌نویسد، نه با کلید API. صفحهٔ مستندات مشاهده‌پذیری داده، در داشبورد شما، آن را در یک جاب CI نشان می‌دهد.

```bash
oneuptime dbt upload [--target-path <dir>] [--manifest <file>] [--run-results <file>] [--project <name>] [--ingestion-key <key>]
```

| گزینه | الزامی | چیست | پیش‌فرض |
| --- | --- | --- | --- |
| `--target-path <dir>` | خیر | پوشه‌ای که dbt آرتیفکت‌هایش را در آن نوشته است | `target` |
| `--manifest <file>` | خیر | مانیفستی که فرستاده می‌شود | `manifest.json` در پوشهٔ هدف |
| `--run-results <file>` | خیر | نتایج اجرایی که فرستاده می‌شوند | `run_results.json` در پوشهٔ هدف |
| `--project <name>` | خیر | نام پروژهٔ dbt، که تنها وقتی لازم است که هیچ مانیفستی فرستاده نشود | پروژهٔ مانیفست |
| `--ingestion-key <key>` | خیر | یک کلید دریافت دادهٔ تله‌متری پروژه | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime dsym upload`

پس از یک ساخت، از CI یا یک مرحلهٔ ساخت Xcode، فایل‌های dSYM یک برنامهٔ iOS را می‌فرستد تا فریم‌های کرش‌ها و هنگ‌های آن در **استثناها** با نام تابع‌هایشان نام‌گذاری شوند و از یک انتشار به انتشار بعدی بر اساس همین تابع‌ها گروه‌بندی شوند. هر dSYM را روی دستگاه شما می‌خواند: یک بستهٔ `.dSYM`، پوشه‌ای از آن‌ها مانند پوشهٔ `dSYMs` یک آرشیو، یک فایل zip از آن‌ها به همان شکلی که App Store Connect می‌دهد، یا فایل DWARF یک dSYM. تنها UUID، معماری و نام تابع‌های هر فایل باینری را می‌فرستد، و با یک کلید دریافت دادهٔ تله‌متری می‌نویسد، نه با کلید API. فایل باینری‌ای که تابع‌هایش از آن حذف شده باشد با یک هشدار کنار گذاشته می‌شود. وقتی OneUptime مشغول است و می‌خواهد که صبر کند، همان‌قدر که خواسته شده و حداکثر یک دقیقه صبر می‌کند و آن‌ها را دوباره می‌فرستد؛ پس از پنجمین تلاش، با خطا پایان می‌یابد. [فایل‌های dSYM را بارگذاری کنید](/docs/rum/mobile-setup#فایلهای-dsym-را-بارگذاری-کنید) را ببینید.

```bash
oneuptime dsym upload <paths...> [--app <name>] [--ingestion-key <key>]
```

| گزینه | الزامی | چیست | پیش‌فرض |
| --- | --- | --- | --- |
| `--app <name>` | خیر | برنامه‌ای که این فایل‌ها به آن تعلق دارند، به‌صورت `service.name` آن، که کنارشان نگه داشته می‌شود | |
| `--ingestion-key <key>` | خیر | یک کلید دریافت دادهٔ تله‌متری پروژه | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime data-checks apply`

بررسی‌های داده پروژه را با یک فایل YAML یکی می‌کند، تا در یک مخزن نگه داشته شوند و مانند کد بازبینی شوند. یک اشتباه در هر جای فایل باعث می‌شود چیزی اعمال نشود و با خطا خارج شود. قالب فایل در [بررسی‌ها و تطبیق‌ها](/docs/data-observability/checks) آمده است.

```bash
oneuptime data-checks apply <file> [--dry-run] [--prune]
```

| گزینه | الزامی | چیست | پیش‌فرض |
| --- | --- | --- | --- |
| `--dry-run` | خیر | می‌گوید چه چیزی تغییر می‌کرد، و چیزی را تغییر نمی‌دهد | خاموش |
| `--prune` | خیر | بررسی‌هایی را که یک اعمال قبلی ساخته و فایل دیگر نامی از آن‌ها نمی‌برد حذف می‌کند | خاموش |

### `oneuptime whoami`

URL و کلید API را که دستور بعدی به کار می‌برد، با کلید پوشانده‌شده، و زمینه‌ای را که از آن آمده‌اند نشان می‌دهد. بدون `--check`، OneUptime را فرانمی‌خواند. [ببینید CLI از چه چیزی استفاده خواهد کرد](/docs/cli/authentication#ببینید-cli-از-چه-چیزی-استفاده-خواهد-کرد) را ببینید.

```bash
oneuptime whoami [--check]
```

| گزینه | الزامی | چیست |
| --- | --- | --- |
| `--check` | خیر | از OneUptime می‌پرسد که آیا کلید را می‌پذیرد، و پروژهٔ کلید، نسخهٔ OneUptime شما و نسخهٔ CLI را نشان می‌دهد |

### `oneuptime resources`

هر نوع رکوردی را که CLI برایش دستور دارد فهرست می‌کند: دستورش، نام‌های مفرد و جمع، نوع و مسیر API، و شمار کل. JSON برای هر کدام `name`، `singularName`، `pluralName`، `modelType`، `apiPath`، `operations` و `actions` را می‌دهد.

```bash
oneuptime resources [--type <type>] [--search <term>]
```

| گزینه | الزامی | چیست | پیش‌فرض |
| --- | --- | --- | --- |
| `--type <type>` | خیر | `database` برای رکوردها، `analytics` برای تله‌متری | هر دو |
| `--search <term>` | خیر | منابع را بر اساس نام دستور، نام مفرد یا جمع، یا مسیر API فیلتر می‌کند | |

### `oneuptime doctor`

اطلاعات ورود CLI، دسترس‌پذیری سرور، هماهنگی نسخهٔ CLI و سرور و احراز هویت را بررسی می‌کند، و با یک کلید API ارشد، آنچه بررسی‌های خود سرور یافته‌اند را هم: یافته‌هایی که سلامت OneUptime در داشبورد مدیریت فهرست می‌کند، از `/api/admin/health/doctor`.

```bash
oneuptime doctor [--json]
oneuptime doctor --compose [folder] [--logs] [--since <duration>] [--reference <reference>] [--all] [--fix] [--yes] [--bundle]
oneuptime doctor --kubernetes [-n <namespace>] [-r <release>] [--kube-context <context>] [--logs] [--since <duration>] [--component <component>] [--all]
```

بررسی `server-health` وقتی سرور یافته‌ای برای رفع فهرست کند، مانند پاسخ ندادن PostgreSQL، ناموفق می‌شود، و فرمان آنگاه با کد 1 خارج می‌شود. وقتی یافته‌ای فقط ارزش نگاه کردن دارد، یا وقتی یکی از بررسی‌های سرور نتوانست اجرا شود، هشدار می‌دهد، و فقط وقتی موفق می‌شود که سرور هیچ مشکلی پیدا نکرده باشد. هر یافته زیر بررسی، همراه راه رفعش، چاپ می‌شود. با هر کلید API دیگری از این بررسی گذشته می‌شود.

با `--json`، بررسی `server-health` یک فهرست `findings` دارد که هر کدام `id` پایدار سرور (مانند `postgres` یا `setup-email`)، `level` (`fix` یا `warn`)، `title`، `sentence`، `fix` و `link` (صفحهٔ داشبورد مدیریت یا راهنمایی که در آن رفع می‌شود) را دارد، و یک فهرست `unchecked` از بررسی‌هایی که نتوانستند اجرا شوند، که هر کدام `check`، `title` و `sentence` را دارد.

با `--compose` یا `--kubernetes`، خود یک نصب را بررسی می‌کند، بدون کلید API. `--compose` بررسی‌های `npm run doctor` را در پوشه‌ای اجرا می‌کند که OneUptime با Docker Compose در آن نصب شده است، پوشهٔ داده‌شده یا پوشهٔ فعلی: بررسی‌های خود آن پوشه، پس همیشه بررسی‌های نسخه‌ای که آنجا نصب است. آن‌ها را با `node` موجود در `PATH` شما اجرا می‌کند، همان‌طور که `npm run doctor` اجرا می‌کند. `--kubernetes` release مربوط به Helm را که `kubectl` به آن می‌رسد بررسی می‌کند، روی هر رایانه‌ای که `kubectl` دارد، از جمله Windows، بدون bash، jq یا curl: هر پاد و اینکه چرا یکی راه نمی‌افتد یا مدام دوباره راه‌اندازی می‌شود، گره‌هایی که روی آن‌ها اجرا می‌شوند، Job مهاجرت یک ارتقا، PersistentVolumeClaimها، مقیاس‌دهی خودکار، آنچه چارت در مقادیر شما یافت، آنچه OneUptime می‌گوید در خودش ایراد دارد، که از درون پاد برنامه پرسیده می‌شود، و اینکه آیا نشانی‌ای که مردم باز می‌کنند از رایانهٔ شما با گواهی‌ای که به آن اعتماد دارد به همین OneUptime می‌رسد. `--context` آنجا زمینهٔ kubectl را نام می‌برد، همان‌طور که `--kube-context` نام می‌برد. `diagnose.sh` همچنان پایگاه‌های داده را از درون پادهایشان، مصرف منابع و ingress را بررسی می‌کند، و بستهٔ پشتیبانی را می‌نویسد.

هر دو آنچه را یافته‌اند از بدترین به بعد چاپ می‌کنند، هر یافته با راه‌حلش، زیر شناسه‌هایی که `npm run doctor` و `diagnose.sh` به آن‌ها می‌دهند، و آنچه OneUptime می‌گوید در خودش ایراد دارد را با همان کلمات. با `--json` هر دو اجرا را به‌صورت یک سند JSON با یک شکل چاپ می‌کنند، همانی که `Scripts/Install/DoctorReport.schema.json` توصیف می‌کند، که `tool` آن برای `--compose` برابر `npm-run-doctor` و برای `--kubernetes` برابر `oneuptime-doctor` است. با `-q` وقتی همه چیز درست است چیزی چاپ نمی‌کنند، و در غیر این صورت فقط آنچه نیاز به توجه دارد. هر دو وقتی چیزی نیاز به رفع ندارد با `0` و وقتی دارد با `1` خارج می‌شوند. `--compose` فقط وقتی با `2` خارج می‌شود که خود doctor نتوانسته باشد اجرا شود یا کارش را تمام کند، همان‌طور که `npm run doctor` خارج می‌شود: گزینه‌ای که نمی‌پذیرد، پوشه‌ای که هیچ OneUptime در آن نصب نیست، بستهٔ پشتیبانی‌ای که نتوانسته بنویسد، یا خطایی از خودش. بررسی‌ای از خود OneUptime که نتوانسته اجرا شود آنجا فهرست می‌شود و کد را تغییر نمی‌دهد. `--kubernetes` وقتی با `2` خارج می‌شود که چیزی نیاز به رفع ندارد اما بررسی‌ای نتوانسته اجرا شود، یا هیچ‌کدام نتوانسته‌اند، همان‌طور که `diagnose.sh` خارج می‌شود: گزینه‌ای به آن داده شده که نمی‌پذیرد، `kubectl` وجود ندارد، به خوشه نمی‌توان رسید، نمی‌تواند تشخیص دهد OneUptime در کدام فضای نام اجرا می‌شود، Kubernetes مجوزی را که یک بررسی نیاز دارد نداده است، `kubectl` نتوانسته آنچه را یک بررسی نیاز دارد بخواند، `--component` جزئی را نام می‌برد که OneUptime اجرا نمی‌کند، یا یکی از بررسی‌های خود OneUptime نتوانسته اجرا شود.

| گزینه | الزامی | چیست | پیش‌فرض |
| --- | --- | --- | --- |
| `--compose [folder]` | خیر | OneUptime نصب‌شده با Docker Compose در این پوشه را، با بررسی‌های `npm run doctor`، بررسی می‌کند | پوشهٔ فعلی |
| `--kubernetes` | خیر | release مربوط به OneUptime در Helm را که `kubectl` به آن می‌رسد بررسی می‌کند | |
| `-n, --namespace <namespace>` | خیر | با `--kubernetes`: فضای نامی که OneUptime در آن اجرا می‌شود | فضای نام پادهایی که برچسب `appname=oneuptime` دارند |
| `-r, --release <release>` | خیر | با `--kubernetes`: release مربوط به Helm | از برچسب‌های پاد برنامه خوانده می‌شود |
| `--kube-context <context>` | خیر | با `--kubernetes`: زمینهٔ kubectl که به کار می‌رود | زمینهٔ فعلی |
| `--component <component>` | خیر | با `--kubernetes`: فقط لاگ‌های این جزء را بخوان، مانند `app` یا `nginx` | همهٔ اجزا |
| `--all` | خیر | بررسی‌هایی را هم که گذشتند فهرست کن | |
| `--logs` | خیر | خطاهایی را که هر جزء در لاگ نوشت نشان بده | |
| `--since <duration>` | خیر | با `--logs`: تا چه اندازه به عقب بخوانی، مانند `30m`، `6h` یا `2d` | `1h` |
| `--reference <reference>` | خیر | با `--compose`: خط‌های لاگی را نشان بده که شناسهٔ ارجاعی را که یک پیام خطا داد نام می‌برند | |
| `--fix` | خیر | با `--compose`: هر راه‌حلی را که می‌تواند انجام دهد پیشنهاد کن، و وقتی پاسخ بله دادید انجامش بده | |
| `--yes` | خیر | با `--fix`: هر راه‌حلی را که پیشنهاد می‌کند بی‌پرسش انجام بده | |
| `--bundle` | خیر | با `--compose`: یک بایگانی هم برای پیوست به درخواست پشتیبانی بنویس. در Kubernetes، `diagnose.sh --bundle` آن را می‌نویسد | |

### `oneuptime logs`

لاگ‌های برنامه را با فیلترهای کاربردی برای سرویس، شدت، بازهٔ زمانی و جست‌وجوی متنی پرس‌وجو و دنبال می‌کند.

```bash
oneuptime logs [--service <name>] [--severity <level>] [--since <duration>] [--search <text>] [--limit <n>] [-f, --follow] [--interval <seconds>]
```

| گزینه | الزامی | چیست | پیش‌فرض |
| --- | --- | --- | --- |
| `--service <name>` | خیر | فیلتر بر اساس نام سرویس یا UUID | |
| `--severity <level>` | خیر | فیلتر بر اساس شدت: `Trace`، `Debug`، `Information`، `Warning`، `Error` یا `Fatal` | |
| `--since <duration>` | خیر | بازهٔ زمانی نسبی مانند `15m`، `1h`، `24h`، `7d` یا یک برچسب زمانی ISO | `1h` |
| `--search <text>` | خیر | فیلتر متن لاگ‌هایی که با این عبارت هم‌خوانی دارند | |
| `--limit <n>` | خیر | بیشینهٔ تعداد ردیف‌های لاگ در هر پرس‌وجو | `50` |
| `-f, --follow` | خیر | ادامهٔ بررسی برای لاگ‌های جدید تا زمان توقف | |
| `--interval <seconds>` | خیر | بازهٔ بررسی بر حسب ثانیه هنگام فعال بودن `--follow`. پس از هر بررسی بدون لاگ تازه، زمان انتظار دو برابر می‌شود، تا حداکثر ۳۰ ثانیه، و با رسیدن لاگ‌های تازه به همین بازه برمی‌گردد | `2` |

### `oneuptime completion`

اسکریپت تکمیل خودکار پوسته را برای `bash`، `zsh`، `fish` یا `powershell` تولید می‌کند. این اسکریپت دستورها، زیردستورهای یک منبع، پرچم‌های هر دستور، قالب‌هایی که `-o` می‌پذیرد و پوسته‌ها را تکمیل می‌کند. پس از `--context`، `context use` و `context delete`، زمینه‌هایی را پیشنهاد می‌کند که در `~/.oneuptime/config.json` ذخیره شده‌اند و هنگام تکمیل با `jq`، یا جایی که `jq` نیست با `node`، خوانده می‌شوند، پس زمینه‌ای که پس از بارگذاری اسکریپت ذخیره شده باشد هم پیشنهاد می‌شود.

```bash
oneuptime completion <shell>
```

| آرگومان | الزامی | چیست |
| --- | --- | --- |
| `<shell>` | بله | پوستهٔ هدف: `bash`، `zsh`، `fish` یا `powershell` |

اسکریپت را در فایل راه‌اندازی پوستهٔ خود بارگذاری کنید:

| Shell | خطی که اضافه می‌کنید |
| --- | --- |
| bash (`~/.bashrc`) | `eval "$(oneuptime completion bash)"` |
| zsh (`~/.zshrc`) | `eval "$(oneuptime completion zsh)"` |
| fish (`~/.config/fish/config.fish`) | `oneuptime completion fish \| source` |
| PowerShell (`$PROFILE`) | `oneuptime completion powershell \| Out-String \| Invoke-Expression` |

### `oneuptime version`

نسخهٔ CLI را چاپ می‌کند، همان‌طور که `oneuptime --version` می‌کند.

```bash
oneuptime version
```

### `oneuptime help`

راهنمای CLI، یا یک دستور، را نشان می‌دهد.

```bash
oneuptime help [command]
```

## متغیرهای محیطی

| متغیر | چه می‌کند |
| --- | --- |
| `ONEUPTIME_API_KEY` | کلید API، وقتی هیچ پرچم `--api-key` کلیدی ندهد |
| `ONEUPTIME_URL` | نشانی OneUptime شما، وقتی هیچ پرچم `--url` نشانی‌ای ندهد |
| `ONEUPTIME_TELEMETRY_INGESTION_KEY` | کلید دریافت دادهٔ تله‌متری‌ای که `oneuptime deploy`، `oneuptime dbt upload` و `oneuptime dsym upload` با آن می‌نویسند، وقتی هیچ پرچم `--ingestion-key` کلیدی ندهد |
| `NO_COLOR` | با هر مقداری، رنگ‌ها را خاموش می‌کند |

## فایل‌ها

| فایل | چه چیزی را نگه می‌دارد |
| --- | --- |
| `~/.oneuptime/config.json` | زمینه‌های ذخیره‌شده، کلیدهای API آن‌ها و زمینهٔ فعلی |

## کدهای خروج

| کد | معنا |
| --- | --- |
| `0` | کار کرد |
| `1` | شکست خورد: OneUptime درخواست را رد کرد، یا دستور اشتباه بود |
| `2` | کلید API قابل‌استفاده‌ای نیست: پیدا نشد، نامعتبر است، یا پایین‌تر از طرحش است |
| `3` | پیدا نشد: OneUptime پاسخ `404` داد |

برای نمونه‌ها [کدهای خروج](/docs/cli/scripting#کدهای-خروج) را ببینید.

## گام‌های بعدی

:::cards
- [نمای کلی CLI](/docs/cli/index): CLI را نصب کنید و نخستین دستورهایتان را اجرا کنید.
- [عملیات روی منابع](/docs/cli/resource-operations): نمونه‌هایی از هر عملیات.
- [اسکریپت‌نویسی و CI/CD](/docs/cli/scripting): CLI در اسکریپت‌ها و خط لوله‌ها.
:::
