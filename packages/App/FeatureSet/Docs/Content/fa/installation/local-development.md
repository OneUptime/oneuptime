# توسعه محلی

OneUptime را از کد منبع روی رایانهٔ خودتان اجرا کنید تا روی آن کار کنید. پشتهٔ توسعه هر سرویس را از کد دریافت‌شدهٔ شما می‌سازد. برای دیدن یک تغییر، ایمیج سرویسی را که تغییر به آن تعلق دارد دوباره بسازید.

برای اجرای یک نسخهٔ منتشرشده، از [Docker Compose](/docs/installation/docker-compose) استفاده کنید.

## پشتهٔ توسعه چگونه کار می‌کند

`npm run dev` کد دریافت‌شدهٔ شما را آماده می‌کند و سپس پشته‌ای را که در `Scripts/Dev/docker-compose.dev.yml` تعریف شده است راه می‌اندازد:

```mermaid title="npm run dev چه می‌کند"
flowchart TB
    Dev["npm run dev"] --> Mode["تغییر config.env به حالت توسعه"]
    Mode --> Prep["آماده‌سازی ابزارها و Dockerfileها"]
    Prep --> Build["ساخت ایمیج‌هایی که وجود ندارند"]
    Build --> Run["راه‌اندازی کانتینرها"]
    Src["کد منبع شما"] -.->|"کپی می‌شود در"| Build
    Run --> Change["پس از هر تغییر، ساخت دوبارهٔ ایمیج آن"]
```

| مرحله | چه اتفاقی می‌افتد |
| --- | --- |
| تغییر به حالت توسعه | `ENVIRONMENT=development` را در `config.env` تنظیم می‌کند. |
| آماده‌سازی | گذرواژهٔ sudo شما را می‌پرسد، ابزارهایی را که نیستند نصب می‌کند (Git، curl، Node.js، Docker، gomplate، ts-node)، روی شاخهٔ فعلی شما `git pull` اجرا می‌کند، تنظیمات تازهٔ `config.example.env` را به `config.env` می‌افزاید و از هر `Dockerfile.tpl` یک `Dockerfile` می‌سازد. |
| ساخت | برای هر سرویسی که هنوز ایمیج ندارد، از کد منبع یکی می‌سازد. نخستین ساخت مدتی طول می‌کشد. |
| اجرا | کانتینرها را راه می‌اندازد. هر کدام کدی را اجرا می‌کند که ایمیجش از آن ساخته شده است. |
| پس از یک تغییر | هیچ‌چیز خودبه‌خود دوباره بارگذاری نمی‌شود: ایمیج سرویسی را که تغییر داده‌اید دوباره بسازید، همان‌طور که [کار روی کد](#کار-روی-کد) می‌گوید. |

وقتی پوشهٔ `ee/` در مخزن هست، App نسخهٔ Enterprise Edition را از آن بارگذاری می‌کند. برای اجرای Community Edition به‌جای آن، `ONEUPTIME_EDITION=community` را در `config.env` تنظیم کنید.

## پیش از شروع

| آنچه نیاز دارید | توضیح |
| --- | --- |
| **Docker** | در macOS و Windows، Docker Desktop؛ در Linux، Docker Engine همراه افزونهٔ Docker Compose v2. |
| **Node.js ۲۶ یا جدیدتر، و npm** | نسخه‌ای که `package.json` مخزن می‌خواهد و CI هم از آن استفاده می‌کند. |
| **Git** | برای کلون کردن مخزن. |
| **دسترسی sudo** | `npm run dev` پیش از نصب هر چیزی گذرواژهٔ شما را می‌پرسد. |
| **پورت‌های آزاد ۸۰ و ۴۴۳** | پشته OneUptime را روی `http://localhost` (پورت ۸۰) و HTTPS را روی پورت ۴۴۳ ارائه می‌کند. |

## راه‌اندازی پشتهٔ توسعه

:::steps
### مخزن را کلون کنید

```bash
git clone https://github.com/OneUptime/oneuptime.git
cd oneuptime
```

### فایل config.env را بسازید

```bash
cp config.example.env config.env
```

مقادیر نمونه برای توسعه همان‌طور که هستند کار می‌کنند. می‌توانید تغییرشان دهید، اما لازم نیست.

### پشته را راه بیندازید

```bash
npm run dev
```

این فرمان گذرواژهٔ sudo شما را می‌پرسد، سپس ایمیج‌ها را می‌سازد و کانتینرها را در پس‌زمینه راه می‌اندازد. راه‌اندازی App را با `docker logs -f oneuptime-app-1` دنبال کنید.

### OneUptime را باز کنید

پیوند ثبت‌نامی را که App هنگام راه‌اندازی در لاگ خود می‌نویسد، در خطی که با `Create the admin account at` شروع می‌شود، باز کنید و ثبت‌نام کنید. فقط پیوندی که توکن راه‌اندازی موجود در `config.env` را در خود دارد می‌تواند نخستین حساب را بسازد. نخستین حساب، مدیر ارشد می‌شود و می‌تواند داشبورد مدیریت را در `http://localhost/admin` باز کند.
:::

## کار روی کد

کانتینرها کدی را اجرا می‌کنند که ایمیج‌هایشان از آن ساخته شده است، پس ذخیره کردن یک فایل هنوز چیزی را عوض نمی‌کند. ایمیجی را که تغییر شما به آن تعلق دارد دوباره بسازید و کانتینر آن را از نو راه بیندازید:

| آنچه تغییر داده‌اید | در | فرمان |
| --- | --- | --- |
| سرور | `rust/`, `ee/Rust/` | `npm run build --services=app && npm run dev --services=app` |
| یک داشبورد یا صفحه‌های وضعیت | `packages/App/FeatureSet/`, `packages/Common/` | `npm run build --services=app && npm run dev --services=app` |
| همین مستندات | `packages/App/FeatureSet/Docs/Content/` | `npm run build --services=app && npm run dev --services=app` |
| صفحهٔ اصلی | `packages/Home/` | `npm run build --services=home && npm run dev --services=home` |

هر سرویس دیگر را همان‌طور نام ببرید که `Scripts/Dev/docker-compose.dev.yml` نام می‌برد، مانند `probe-1`. فقط `test-server` هنگام ذخیره کردن تغییر را می‌گیرد: کد منبع آن درون کانتینرش سوار شده است.

پیش از باز کردن یک pull request، تغییر خود را روی رایانهٔ خودتان و بیرون از کانتینرها بررسی کنید. برای این کار وابستگی‌ها را یک بار نصب کنید: `npm install` را در ریشهٔ مخزن اجرا کنید (برای ESLint)، سپس `npm run install-modules` را، که `node_modules` هر بسته را پاک و دوباره نصب می‌کند و مدتی طول می‌کشد.

:::steps
### آنچه را تغییر داده‌اید کامپایل کنید

کامپایلر را در هر بسته‌ای که تغییر داده‌اید اجرا کنید، برای نمونه در App:

```bash
cd packages/App
npm run compile
```

### فقط فایل‌های خودتان را lint کنید

از ریشهٔ مخزن، فایل‌هایی را که شاخهٔ شما تغییر داده lint کنید و آنچه را ESLint می‌تواند اصلاح کند اصلاح کنید:

```bash
npm run fix-lint:changed
```

این دستور هر فایلی را که با `origin/main` فرق دارد، چه commit شده باشد چه نه، برمی‌دارد و ESLint را برای هر پروژهٔ TypeScript که آن فایل‌ها به آن تعلق دارند یک بار اجرا می‌کند: یک `npx eslint` روی فایل‌های چند بسته حافظه کم می‌آورد. برای lint کردن فایل‌های دیگر به همین شیوه، آن‌ها را پس از `--` بیاورید:

```bash
node Scripts/Lint/LintByProject.js --fix -- packages/App/path/to/File.ts
```

از `npm run lint` و `npm run fix-lint` پرهیز کنید: این دو کل مخزن را lint می‌کنند.

### آزمون‌هایی را که تغییرتان را پوشش می‌دهند اجرا کنید

در بسته، به‌جای کل مجموعه فقط فایل‌های آزمون مرتبط را اجرا کنید:

```bash
cd packages/App
npx jest Tests/path/to/YourChange.test.ts
```
:::

### ساختن سرور Rust

سرور به زبان Rust نوشته شده است: crateهای آن در `rust/` و crateهای Enterprise Edition در `ee/Rust/` هستند. پشتهٔ توسعه آن را از کد دریافت‌شدهٔ شما در یک کانتینر Linux (`rust/Dockerfile.app`) می‌سازد، روی macOS هم.

برای ساختن آن با `cargo` بیرون از کانتینرها، از Linux استفاده کنید. روی Debian یا Ubuntu، `build-essential`، `pkg-config` و `libssl-dev` را نصب کنید، و Rust را با rustup، که نسخه را از `rust/rust-toolchain.toml` برمی‌دارد. روی macOS، `cargo` را در یک ماشین مجازی Linux یا یک کانتینر Linux اجرا کنید: `cargo build` بومی روی macOS هنوز کار نمی‌کند ([#14564](https://github.com/OneUptime/oneuptime/issues/14564)).

```bash
cd rust
cargo build -p oneuptime
```

### مهاجرت‌های پایگاه داده

[Database migrations](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/Docs/migrations/README.md) در مخزن می‌گوید چطور یک مهاجرت بنویسید و نسخهٔ پیش از آن برای ادامهٔ کار به چه نیاز دارد. به‌طور خلاصه:

| پایگاه داده | چگونه یک مهاجرت اضافه کنید |
| --- | --- |
| PostgreSQL | در `rust/`، فرمان `cargo run --bin oneuptime -- generate schema-unpack` را اجرا کنید و اسکیمایی را که می‌نویسد تغییر دهید. آن را با `generate schema-pack` بازگردانید و سپس `generate all` را اجرا کنید، هر دو به همان شکل. دستورها را در `rust/crates/ou-db-pg/migrations/<timestamp>-<Name>.sql` بنویسید و فایل را در `rust_schema_migrations()` در `rust/crates/ou-db-pg/src/release.rs` فهرست کنید: تا آنجا فهرست نشود اجرا نمی‌شود. |
| ClickHouse | یک مدخل به `BUILTIN_CLICKHOUSE_MIGRATIONS` در `rust/crates/ou-db-ch/src/schema.rs` و به سبک مدخل‌های موجود اضافه کنید. |

## مرجع

### فرمان‌ها

این‌ها را از ریشهٔ مخزن اجرا کنید.

| کار | فرمان |
| --- | --- |
| راه‌اندازی پشته، یا اعمال تغییرات `config.env` | `npm run dev` |
| دیدن تغییر یک سرویس، مانند `app` | `npm run build --services=app && npm run dev --services=app` |
| ساخت دوبارهٔ همهٔ ایمیج‌ها پس از تغییر وابستگی‌ها | `npm run build`، سپس `npm run dev` |
| ساخت دوبارهٔ ایمیج‌ها از صفر | `npm run force-build-dev`، سپس `npm run dev` |
| فهرست کانتینرهای در حال اجرا | `docker ps` |
| دنبال کردن لاگ‌های یک سرویس | `docker logs -f oneuptime-app-1` |
| توقف پشته و حذف کانتینرهای آن | `npm run down` |

`npm run down` داده‌های شما را نگه می‌دارد: حجم‌های PostgreSQL و ClickHouse باقی می‌مانند.

### پورت‌ها

پشتهٔ توسعه ذخیره‌گاه‌های داده را منتشر می‌کند تا بتوانید با ابزارهای خودتان به آن‌ها وصل شوید. گذرواژه‌ها در `config.env` هستند.

| سرویس | نشانی | ورود با |
| --- | --- | --- |
| OneUptime | `http://localhost` | حسابی که ساختید |
| PostgreSQL | `localhost:5400` | کاربر `postgres`، پایگاه داده `oneuptimedb`، گذرواژه `DATABASE_PASSWORD` |
| ClickHouse | `localhost:8189` (HTTP)، `localhost:9034` (بومی) | کاربر `default`، پایگاه داده `oneuptime`، گذرواژه `CLICKHOUSE_PASSWORD` |
| Valkey | `localhost:6310` | گذرواژه `VALKEY_PASSWORD` |

## عیب‌یابی

:::details npm run dev روی git pull می‌ایستد
`npm run dev` پیش از ساخت، روی شاخهٔ فعلی شما `git pull` اجرا می‌کند. Git روی شاخه‌ای که upstream ندارد، یا وقتی pull تغییرات commitنشدهٔ شما را بازنویسی می‌کند، نمی‌پذیرد. upstream شاخه را تنظیم کنید (برای نمونه با push کردن آن با `git push -u origin <branch>`) یا کارتان را commit کنید، سپس `npm run dev` را دوباره اجرا کنید.
:::

:::details npm run dev هنگام نصب یک ابزار می‌ایستد
آن ابزار را خودتان نصب کنید، برای نمونه gomplate یا ts-node، و `npm run dev` را دوباره اجرا کنید: از هر ابزاری که از پیش نصب است می‌گذرد.
:::

:::details یک سرویس پس از تغییر وابستگی‌هایش از کار می‌افتد
ایمیج‌ها هنوز وابستگی‌های قدیمی را دارند. آن‌ها را با `npm run build` دوباره بسازید، سپس پشته را با `npm run dev` دوباره راه بیندازید. اگر کافی نبود، با `npm run force-build-dev` از صفر بسازید.
:::

:::details پورت ۸۰ یا ۴۴۳ از پیش در حال استفاده است
برنامهٔ دیگری روی رایانهٔ شما، اغلب یک وب‌سرور محلی، پورت را گرفته است. آن را متوقف کنید، سپس `npm run dev` را دوباره اجرا کنید.
:::

## گام‌های بعدی

:::cards
- [معماری خودمیزبان](/docs/self-hosted/architecture): سرویس‌هایی که همین حالا راه انداختید چگونه کنار هم کار می‌کنند.
- [Docker Compose](/docs/installation/docker-compose): اجرای یک نسخهٔ منتشرشده روی یک سرور.
- [مرجع API](/docs/api-reference/api-reference): فراخوانی API نمونهٔ محلی شما.
:::
