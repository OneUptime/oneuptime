# یکپارچه‌سازی Telegram

یک ربات [Telegram](https://telegram.org) را به سرور خودمیزبان OneUptime خود وصل کنید تا افراد آنکال هشدارها، رخدادها و به‌روزرسانی‌های وضعیت را مستقیم در Telegram دریافت کنند. راه‌اندازی با [@BotFather](https://t.me/BotFather) حدود یک دقیقه زمان می‌برد و بدون نیاز به پورت ورودی و بدون دستور `curl` پشت VPN یا فایروال هم بلافاصله کار می‌کند.

:::cards
- [اتصال ربات](#اتصال-ربات): یک ربات با `@BotFather` بسازید و در یک مرحله وصل کنید.
- [ارسال پیام آزمایشی](#ارسال-پیام-آزمایشی): مطمئن شوید ربات شما می‌تواند به یک چت Telegram پیام بفرستد.
- [فعال کردن Telegram در پروژه‌ها](#فعال-کردن-telegram-در-پروژهها): Telegram را در هر پروژه روشن کنید و حساب‌های کاربران را وصل کنید.
- [نظرسنجی در برابر وب‌هوک](#نظرسنجی-در-برابر-وبهوک): OneUptime چگونه پیام‌های تأیید `/start` را دریافت می‌کند.
- [عیب‌یابی](#عیبیابی): خطاهای رایج Telegram و روش رفع آن‌ها.
:::

## نحوهٔ کارکرد

```mermaid title="اتصال و هشداردهی از راه ربات Telegram"
flowchart TB
    responder["پاسخ‌دهنده کد<br/>/start را می‌فرستد"] --> telegram["API ربات Telegram"]
    telegram -->|"نظرسنجی یا وب‌هوک"| oneuptime["OneUptime"]
    oneuptime -->|"HTTPS خروجی"| alert["هشدار در چت<br/>پاسخ‌دهنده"]
```

ارسال هشدارها همیشه با HTTPS خروجی از OneUptime به `api.telegram.org` انجام می‌شود. برای وصل کردن یک حساب شخصی Telegram، هر فرد `/start <code>` را به ربات شما می‌فرستد تا OneUptime شناسهٔ چت او را ثبت کند. به‌طور پیش‌فرض، OneUptime این پیام‌ها را از راه HTTPS خروجی از Telegram می‌گیرد (**Poll Telegram for Messages**)، بنابراین هیچ درخواستی از اینترنت لازم نیست به سرور شما برسد.

## اتصال ربات

:::steps
### ساخت ربات در Telegram

Telegram را باز کنید، با [@BotFather](https://t.me/BotFather) گفتگو کنید و `/newbot` بفرستید. راهنما را دنبال کنید تا یک نام نمایشی و یک نام کاربری که به `bot` ختم می‌شود انتخاب کنید (برای نمونه `OneUptimeAlertsBot`). توکن رباتی را که BotFather برمی‌گرداند کپی کنید، مانند `8012345678:ABCdefGHIjklMNOpqrsTUVwxyz-0987654321`.

### جای‌گذاری توکن در OneUptime

در داشبورد مدیریت، به **تنظیمات ← Telegram** بروید، توکن را در **Bot Token** بگذارید و روی **Connect Bot** کلیک کنید.

OneUptime توکن را با Telegram بررسی می‌کند، نام کاربری ربات را به‌طور خودکار پر می‌کند و **Poll Telegram for Messages** را روشن می‌کند.
:::

اگر سرور شما هنگام ذخیرهٔ تنظیمات به `api.telegram.org` دسترسی ندارد، زیر فیلد توکن روی **Enter bot username manually** کلیک کنید تا **Bot Token** و **Bot Username** را مستقیم ذخیره کنید.

## ارسال پیام آزمایشی

:::steps
### شروع گفتگو با ربات

ربات خود را در Telegram باز کنید (روی پیوند `@username` در بالای کارت **Telegram Bot** کلیک کنید) و `/start` بفرستید. Telegram فقط وقتی اجازه می‌دهد ربات به کسی پیام بدهد که آن فرد پیش‌تر گفتگویی با ربات شروع کرده باشد.

### یافتن شناسهٔ چت

هر پیامی به [@userinfobot](https://t.me/userinfobot) در Telegram بفرستید تا شناسهٔ عددی چت خود را ببینید.

### ارسال پیام آزمایشی

این شناسهٔ چت را زیر **Send Test Message** وارد کنید و روی **Send Test Message** کلیک کنید. بررسی کنید پیام آزمایشی در Telegram برسد.
:::

## فعال کردن Telegram در پروژه‌ها

:::steps
### روشن کردن Telegram در هر پروژه

Telegram در هر پروژهٔ جدید خاموش است. مالک پروژه، یک **مدیر صورت‌حساب** یا کسی با **Manage Billing** باید **Telegram** را در **تنظیمات پروژه ← اعلان‌ها ← کانال‌های اعلان** روشن کند. مدیر پروژه نمی‌تواند این کلید را تغییر دهد.

### کاربران حساب خود را وصل می‌کنند

اعضای تیم **تنظیمات کاربر ← روش‌های اعلان ← Telegram** را باز می‌کنند و روی **Add Telegram Account** کلیک می‌کنند. پنجرهٔ **Verify Telegram Account** بلافاصله باز می‌شود تا کد QR را اسکن کنند، روی **Open in Telegram** بزنند یا دستور `/start` را در Telegram کپی کنند، و سپس روی **I've sent the message — check** کلیک کنند.

### انتخاب رویدادها و قوانین آنکال

تأیید حساب بلافاصله قوانین پیش‌فرض آنکال را برای آن می‌افزاید. پاسخ‌دهندگان می‌توانند در **تنظیمات کاربر ← تنظیمات اعلان** انتخاب کنند کدام به‌روزرسانی‌ها به Telegram بیاید و ترتیب هشداردهی خود را در **تنظیمات کاربر ← نحوهٔ دسترسی به من** تنظیم کنند.
:::

## نظرسنجی در برابر وب‌هوک

کاربران با فرستادن `/start <code>` به ربات شما حساب Telegram خود را وصل می‌کنند. OneUptime می‌تواند این پیام‌ها را به دو روش دریافت کند:

| حالت | بهترین کاربرد | دسترسی ورودی لازم |
| --- | --- | --- |
| **Poll Telegram for Messages** (پیش‌فرض) | تقریباً هر نصبی، از جمله پشت VPN یا فایروال | هیچ (فقط HTTPS خروجی) |
| **Webhook** (اختیاری) | نصب‌های HTTPS عمومی که ارسال مستقیم از Telegram را ترجیح می‌دهند | `POST /api/notification/telegram/webhook` روی HTTPS |

### نظرسنجی (توصیه‌شده)

**Connect Bot** گزینهٔ **Poll Telegram for Messages** را خودکار روشن می‌کند. OneUptime هر چند ثانیه پیام‌های تازهٔ `/start` را با HTTPS خروجی از Telegram می‌گیرد، بدون راز وب‌هوک و بدون قانون ورودی در فایروال. اگر ربات پیش‌تر وب‌هوکی داشته باشد، OneUptime آن را خودکار حذف می‌کند، زیرا Telegram به‌روزرسانی‌های یک ربات را یا به وب‌هوک می‌فرستد یا به `getUpdates`، هرگز هر دو را هم‌زمان نه.

### وب‌هوک (اختیاری)

اگر سرور شما روی HTTPS عمومی در دسترس است و ترجیح می‌دهید Telegram پیام‌های `/start` را مستقیم به OneUptime بفرستد:

:::steps
### باز کردن More settings

در **Admin Dashboard ← تنظیمات ← Telegram**، بخش **More settings** را در پایین صفحه باز کنید.

### خاموش کردن نظرسنجی

**Poll Telegram for Messages** را خاموش کنید.

### ثبت وب‌هوک با یک کلیک

روی **Register Webhook** کلیک کنید. OneUptime یک توکن راز قوی ۴۳ کاراکتری می‌سازد، ذخیره می‌کند و خودکار API `setWebhook` در Telegram را برای `POST /api/notification/telegram/webhook` فرا می‌خواند.
:::

در همین بخش می‌توانید روی **Check Status** کلیک کنید تا نشانی ثبت‌شده در Telegram، پیام‌های در انتظار و آخرین خطای تحویل را ببینید، روی **Rotate Secret** کلیک کنید تا راز تازهٔ `X-Telegram-Bot-Api-Secret-Token` ساخته و در Telegram ثبت شود، یا اگر وب‌هوک را با نشانی پروکسی معکوس سفارشی ثبت می‌کنید، **Show manual curl command** را باز کنید.

Telegram درخواست‌های وب‌هوک را از `149.154.160.0/20` و `91.108.4.0/22` می‌فرستد، پس فایروال‌ها می‌توانند دسترسی ورودی را به همین بازه‌ها محدود کنند. [پشت VPN یا فایروال](/docs/self-hosted/behind-a-firewall#telegram) را ببینید.

## عیب‌یابی

:::details "Forbidden: bot can't initiate conversation with a user"
Telegram اجازه نمی‌دهد ربات پیش از آنکه کاربر گفتگویی با ربات آغاز کند به او پیام بدهد. ربات خود را در Telegram باز کنید، `/start` بفرستید و دوباره **Send Test Message** را امتحان کنید.
:::

:::details "Telegram did not accept this bot token" یا "Unauthorized"
بررسی کنید که کل توکن را از `@BotFather` (`digits:characters`) بدون فاصله یا متن اضافه کپی کرده باشید. اگر توکن در `@BotFather` باطل شده است، روی **Edit Bot** کلیک کنید و توکن تازه را ذخیره کنید.
:::

:::details اعضای تیم نمی‌توانند حساب Telegram به یک پروژه بیفزایند
Telegram در هر پروژه خاموش است. از مالک پروژه، یک **مدیر صورت‌حساب** یا کسی با **Manage Billing** بخواهید **Telegram** را در **تنظیمات پروژه ← اعلان‌ها ← کانال‌های اعلان** روشن کند.
:::

:::details تأیید حساب روی "Still waiting" می‌ماند
بخش **More settings** را در **Admin Dashboard ← تنظیمات ← Telegram** باز کنید. اگر **Poll Telegram for Messages** روشن است، بررسی کنید سرور بتواند با HTTPS به `api.telegram.org` برسد. اگر از وب‌هوک استفاده می‌کنید، روی **Check Status** کلیک کنید تا مطمئن شوید Telegram بدون خطای گواهی یا فایروال به نقطهٔ پایانی HTTPS شما می‌رسد.
:::

:::details "Telegram webhooks require an HTTPS URL"
Telegram وب‌هوک‌ها را فقط به نقاط پایانی HTTPS عمومی با گواهی TLS معتبر تحویل می‌دهد. اگر سرور OneUptime شما روی HTTP ساده یا در شبکهٔ خصوصی اجرا می‌شود، **Poll Telegram for Messages** را روشن نگه دارید.
:::

## گام‌های بعدی

:::cards
- [روش‌های اعلان](/docs/notifications/notification-methods): پاسخ‌دهندگان چگونه حساب Telegram خود را وصل و تأیید می‌کنند.
- [پشت VPN یا فایروال](/docs/self-hosted/behind-a-firewall#telegram): OneUptime را بیرون از اینترنت عمومی نگه دارید و همچنان هشدارهای Telegram بگیرید.
- [مرحلهٔ گردش کاری Telegram](/docs/integrations/telegram): به‌روزرسانی‌های هشدار و رخداد را از یک گردش کاری به گروه یا کانال Telegram بفرستید.
- [متریک‌های تحویل اعلان](/docs/self-hosted/notification-delivery-metrics): نرخ تحویل و خطاهای Telegram را اندازه بگیرید.
:::
