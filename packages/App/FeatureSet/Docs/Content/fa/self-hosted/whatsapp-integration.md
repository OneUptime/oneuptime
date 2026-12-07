# یکپارچه‌سازی WhatsApp

حساب [Meta WhatsApp Business Platform](https://business.facebook.com/) خود را به سرور خودمیزبان OneUptime وصل کنید تا افراد آنکال هشدارها، رخدادها و کدهای تأیید را از طریق WhatsApp دریافت کنند. ارسال هشدارها فقط به دو مقدار نیاز دارد — یک **Access Token** دائمی و **Phone Number ID** عددی — و از راه HTTPS خروجی بدون نیاز به پورت ورودی کار می‌کند.

:::cards
- [اتصال Meta WhatsApp](#اتصال-meta-whatsapp): توکن System User بسازید و اعتبارنامه‌ها را در یک مرحله بررسی کنید.
- [تأیید قالب‌های پیام](#تأیید-قالبهای-پیام): با دو قالب ضروری شروع کنید و وضعیت تأیید را زنده بررسی کنید.
- [ارسال پیام آزمایشی](#ارسال-پیام-آزمایشی): تحویل پیام را با `oneuptime_test_notification` تأیید کنید.
- [فعال کردن WhatsApp در پروژه‌ها](#فعال-کردن-whatsapp-در-پروژهها): WhatsApp را در هر پروژه روشن کنید تا اعضا شماره‌های خود را تأیید کنند.
- [وب‌هوک‌های وضعیت تحویل (اختیاری)](#وبهوکهای-وضعیت-تحویل-اختیاری): رسیدهای Delivered، Read و Failed را از Meta پیگیری کنید.
- [عیب‌یابی](#عیبیابی): خطاهای رایج Meta WhatsApp و روش رفع آن‌ها.
:::

## نحوهٔ کارکرد

```mermaid title="ارسال هشدارها و به‌روزرسانی اختیاری تحویل از راه Meta WhatsApp"
flowchart TB
    oneuptime["OneUptime"] -->|"HTTPS خروجی<br/>(پیام قالبی)"| meta["Meta Graph API"]
    meta --> responder["WhatsApp پاسخ‌دهنده"]
    meta -.->|"وب‌هوک امضاشده اختیاری<br/>(Delivered / Read / Failed)"| oneuptime
```

همهٔ هشدارها و کدهای تأیید خروجی از راه HTTPS خروجی از OneUptime به `graph.facebook.com` ارسال می‌شوند. Meta برای هر پیام WhatsApp که از سوی کسب‌وکار آغاز می‌شود قالب تأییدشده می‌خواهد. وب‌هوک‌های وضعیت تحویل اختیاری هستند: بدون آن‌ها هشدارها عادی ارسال می‌شوند و با افزودن آن‌ها OneUptime وضعیت‌های `Delivered`، `Read` و `Failed` را در گزارش‌های WhatsApp و خط زمانی آنکال ثبت می‌کند.

## اتصال Meta WhatsApp

:::steps
### ساخت توکن System User در Meta Business Manager

به [Meta Business Manager](https://business.facebook.com/) وارد شوید، **Business Settings → Accounts → WhatsApp Accounts** را باز کنید و حسابی را که مالک شماره فرستندهٔ تأییدشدهٔ شماست انتخاب کنید. در **Business Settings → Users → System Users** یک کاربر سیستمی با نقش **Admin** بسازید، آن را به آن حساب WhatsApp Business اختصاص دهید و یک توکن دائمی با مجوزهای `whatsapp_business_messaging` و `whatsapp_business_management` بسازید.

### کپی کردن Access Token و Phone Number ID

**Access Token** دائمی و **Phone Number ID** عددی شماره فرستنده را از Meta WhatsApp Manager کپی کنید. مطمئن شوید **Phone Number ID** عددی را کپی می‌کنید، نه خود شماره تلفن قالب‌بندی‌شده را.

### اتصال در داشبورد مدیریت

در داشبورد مدیریت، به **تنظیمات ← WhatsApp** بروید، **Access Token** و **Phone Number ID** را جای‌گذاری کنید و روی **Connect WhatsApp** کلیک کنید.

OneUptime پیش از ذخیره، هر دو مقدار را زنده با Meta Graph API بررسی می‌کند. اگر سرور شما هنگام ذخیره به `graph.facebook.com` دسترسی ندارد، زیر **Connect WhatsApp** روی **Save credentials without verifying** کلیک کنید.
:::

## تأیید قالب‌های پیام

Meta هر پیام قالبی WhatsApp را مسدود می‌کند تا زمانی که قالبی با نام دقیق، زبان (`en`) و متغیرهای یکسان در [Meta WhatsApp Manager](https://business.facebook.com/wa/manage/message-templates/) تأیید شده باشد.

با این دو قالب ضروری شروع کنید:

| نام قالب | دسته | کاربرد |
| --- | --- | --- |
| `oneuptime_test_notification` | Utility | **Send Test Message** در **داشبورد مدیریت ← تنظیمات ← WhatsApp** |
| `oneuptime_verification_code` | Authentication | کدهای تأیید ۶ رقمی هنگام افزودن شماره WhatsApp توسط پاسخ‌دهندگان |

در **داشبورد مدیریت ← تنظیمات ← WhatsApp**، هر دو قالب ضروری در کارت **Message Templates** با دکمه‌های کپی یک‌کلیکی نام و متن نمایش داده می‌شوند. برای جستجو و کپی همهٔ قالب‌های آنکال و مالک، روی **Browse All Templates** کلیک کنید.

### بررسی زندهٔ وضعیت تأیید

**More settings** را باز کنید، روی **Edit Meta IDs** کلیک کنید و **Business Account ID** عددی (WABA ID) خود را از **Business Settings → Business Info** (یا **Business Settings → WhatsApp Accounts → Settings**) ذخیره کنید. سپس در **Message Templates** روی **Check Approval Status** کلیک کنید تا تعداد Approved، Pending، Missing و Rejected مستقیم از Meta Graph API خوانده شود.

## ارسال پیام آزمایشی

:::steps
### تأیید شدن قالب آزمایشی را بررسی کنید

مطمئن شوید `oneuptime_test_notification` در Meta WhatsApp Manager تأیید شده است.

### ارسال پیام آزمایشی

در **Send Test Message** شماره گیرنده را با قالب کامل بین‌المللی E.164 (برای نمونه `+11234567890`) وارد کنید و روی **Send Test Message** کلیک کنید. رسیدن پیام در WhatsApp را بررسی کنید.
:::

## فعال کردن WhatsApp در پروژه‌ها

:::steps
### روشن کردن WhatsApp در هر پروژه

WhatsApp در هر پروژهٔ جدید به‌طور پیش‌فرض خاموش است. مالک پروژه، یک **Billing Admin** یا فردی با دسترسی **Manage Billing** گزینهٔ **WhatsApp** را در **تنظیمات پروژه ← اعلان‌ها ← کانال‌های اعلان** روشن می‌کند. مدیر پروژه نمی‌تواند این کلید را تغییر دهد.

### پاسخ‌دهندگان شماره‌های خود را اضافه و تأیید می‌کنند

اعضای تیم **تنظیمات کاربر ← روش‌های اعلان ← WhatsApp** را باز می‌کنند، روی **Add WhatsApp Number** کلیک می‌کنند و کد تأیید ۶ رقمی ارسال‌شده با `oneuptime_verification_code` را وارد می‌کنند.

### انتخاب رویدادها و قوانین آنکال

تأیید شماره بلافاصله قوانین آنکال پیش‌فرض را اضافه می‌کند. پاسخ‌دهندگان می‌توانند در **تنظیمات کاربر ← تنظیمات اعلان** رویدادهای WhatsApp را انتخاب کرده و در **تنظیمات کاربر ← نحوهٔ تماس با من** نردبان هشدار را تنظیم کنند.
:::

## وب‌هوک‌های وضعیت تحویل (اختیاری)

هشدارها و کدهای تأیید بدون وب‌هوک کار می‌کنند. اگر سرور شما روی HTTPS عمومی در دسترس است و می‌خواهید Meta وضعیت‌های `Delivered`، `Read` و `Failed` را به OneUptime گزارش دهد:

:::steps
### تولید Verify Token و ذخیرهٔ App Secret

در **داشبورد مدیریت ← تنظیمات ← WhatsApp** بخش **More settings** را در پایین صفحه باز کنید. روی **Generate Verify Token** کلیک کنید تا OneUptime یک **Webhook Verify Token** قوی بسازد و ذخیره کند. سپس [Meta for Developers](https://developers.facebook.com/apps/) را باز کنید، **App Secret** را از **Settings → Basic** کپی کنید و از راه **Edit Webhook Settings** ذخیره نمایید.

### اشتراک در Meta for Developers

در اپلیکیشن Meta خود، **WhatsApp → Configuration → Webhooks** را باز کنید و روی **Configure** کلیک کنید. **Webhook Callback URL** (`https://<your-host>/api/notification/whatsapp/webhook`) و **Webhook Verify Token** را وارد کنید، تأیید را ثبت نمایید و در فیلد `messages` مشترک شوید.
:::

OneUptime سرآیند `X-Hub-Signature-256` را در هر درخواست ورودی `POST /api/notification/whatsapp/webhook` با **App Secret** شما بررسی می‌کند و درخواست‌های بدون امضا یا نامعتبر را رد می‌کند. برای نکات فایروال، [پشت VPN یا فایروال](/docs/self-hosted/behind-a-firewall#whatsapp) را ببینید.

## عیب‌یابی

:::details خطای «Meta rejected this access token» یا منقضی شدن توکن
توکن‌های موقت صفحهٔ API Setup متا پس از ۲۴ ساعت منقضی می‌شوند. یک توکن دائمی برای System User با نقش **Admin** در Meta Business Manager با مجوزهای `whatsapp_business_messaging` و `whatsapp_business_management` بسازید و با **Edit Credentials** آن را به‌روزرسانی کنید.
:::

:::details خطای «Template name does not exist in the translation» هنگام آزمایش
قالب `oneuptime_test_notification` (زبان `en`) را در Meta WhatsApp Manager بسازید و منتظر تأیید Meta بمانید. **Business Account ID** را ذخیره کنید و روی **Check Approval Status** کلیک کنید تا وضعیت **Approved** آن تأیید شود.
:::

:::details اعضای تیم نمی‌توانند در یک پروژه شماره WhatsApp اضافه کنند
WhatsApp در هر پروژه به‌طور پیش‌فرض خاموش است. از مالک پروژه، **Billing Admin** یا فردی با دسترسی **Manage Billing** بخواهید **WhatsApp** را در **تنظیمات پروژه ← اعلان‌ها ← کانال‌های اعلان** روشن کند.
:::

:::details وضعیت تحویل به جای «Delivered» یا «Read» روی «Sent» می‌ماند
در **داشبورد مدیریت ← تنظیمات ← WhatsApp** بخش **More settings** را باز کنید و مطمئن شوید هر دو **Webhook Verify Token** و **App Secret** ثبت شده‌اند، سرور شما از راه HTTPS عمومی در `/api/notification/whatsapp/webhook` در دسترس است و اپلیکیشن Meta در فیلد `messages` مشترک است.
:::

## گام‌های بعدی

:::cards
- [روش‌های اعلان](/docs/notifications/notification-methods): چگونه پاسخ‌دهندگان شماره‌های WhatsApp را اضافه و تأیید می‌کنند.
- [پشت VPN یا فایروال](/docs/self-hosted/behind-a-firewall#whatsapp): OneUptime را بیرون از اینترنت عمومی نگه دارید و همچنان هشدار WhatsApp بفرستید.
- [معیارهای تحویل اعلان](/docs/self-hosted/notification-delivery-metrics): نرخ تحویل و خطاهای WhatsApp را اندازه بگیرید.
- [یکپارچه‌سازی Telegram](/docs/self-hosted/telegram-integration): یک ربات Telegram را در کنار WhatsApp وصل کنید.
:::
