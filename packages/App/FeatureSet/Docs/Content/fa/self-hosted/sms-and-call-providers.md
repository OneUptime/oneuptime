# ارائه‌دهندگان پیامک و تماس

‏OneUptime از ۱۳ ارائه‌دهنده بومی پیامک و تماس صوتی در پلتفرم‌های CPaaS ابر عمومی، ارائه‌دهندگان ابری بزرگ و زیرساخت‌های محلی در شبکه‌های ایزوله پشتیبانی می‌کند. می‌توانید در هر دو سطح سراسری سرور و هر پروژه، ارائه‌دهنده جداگانه‌ای برای پیامک و برای تماس صوتی پیکربندی کنید.

:::cards
- [ارائه‌دهندگان پشتیبانی‌شده](#ارائهدهندگان-پشتیبانیشده): مقایسه کانال‌ها، DTMF تعاملی، سیاست‌های تماس ورودی و آمادگی برای شبکه ایزوله.
- [مسیریابی ترکیبی](#مسیریابی-ترکیبی): ترکیب هر ارائه‌دهنده پیامک با هر ارائه‌دهنده تماس صوتی در سطح سراسری یا هر پروژه.
- [پیکربندی در داشبورد](#پیکربندی-در-داشبورد): تعیین پیش‌فرض‌های سرور یا اعتبارنامه‌های ارائه‌دهنده برای هر پروژه.
- [بازنویسی با متغیرهای محیطی و Helm](#بازنویسی-با-متغیرهای-محیطی-و-helm): مدیریت مسیریابی ارائه‌دهندگان به‌صورت کد با Docker Compose یا Helm.
- [پیامک و تماس در شبکه ایزوله](/docs/self-hosted/air-gapped-sms-and-calls): اجرای هشداردهی بدون دسترسی اینترنت با استفاده از SMPP، SNPP، مودم‌های سیم‌کارتی یا SIP.
:::

## مسیریابی ترکیبی

تحویل پیامک و تحویل تماس صوتی در هر هشدار، فراخوانی آنکال، تأیید شماره تلفن و اعلان صفحه وضعیت به‌طور مستقل تعیین می‌شوند. برای نمونه، یک استقرار می‌تواند پیامک را از طریق SMSC داخلی با SMPP یا Amazon SNS ارسال کند و هم‌زمان تماس‌های صوتی تعاملی را از طریق Telnyx، AWS End User Messaging یا درگاه صوتی SIP آفلاین برقرار نماید.

```mermaid title="مسیریابی مستقل ارائه‌دهندگان پیامک و تماس"
flowchart TB
    Alert["اعلان OneUptime"]
    SmsPath["کانال پیامک"]
    CallPath["کانال تماس صوتی"]
    SmsProv["ارائه‌دهنده پیامک<br/>Twilio، AWS<br/>SMPP و SNPP"]
    CallProv["ارائه‌دهنده تماس<br/>Twilio، Telnyx<br/>و درگاه SIP"]
    Alert --> SmsPath
    Alert --> CallPath
    SmsPath --> SmsProv
    CallPath --> CallProv
```

ترتیب اولویت برای هر کانال:

1. بازنویسی پروژه که در **تنظیمات پروژه** > **اعلان‌ها** > **کانال‌های اعلان** پیکربندی شده و با آن کانال مطابقت دارد (**تماس و پیامک**، **فقط پیامک** یا **فقط تماس**).
2. بازنویسی سراسری با متغیر محیطی (`GLOBAL_SMS_PROVIDER` یا `GLOBAL_CALL_PROVIDER`).
3. پیکربندی سراسری سرور ذخیره‌شده در **Admin Dashboard** > **تنظیمات** > **تماس و پیامک**.

## ارائه‌دهندگان پشتیبانی‌شده

| ارائه‌دهنده | پیامک | تماس صوتی | DTMF تعاملی | تماس ورودی | آماده برای شبکه ایزوله |
| --- | --- | --- | --- | --- | --- |
| Twilio | بله | بله | بله | بله | خیر |
| AWS End User Messaging | بله | بله | خیر | خیر | GovCloud / VPC |
| Amazon SNS | بله | خیر | خیر | خیر | GovCloud / VPC |
| Telnyx | بله | بله | بله | بله | خیر |
| Vonage | بله | بله | بله | بله | خیر |
| Plivo | بله | بله | بله | بله | خیر |
| Azure Communication Services | بله | بله | بله | خیر | Azure Gov |
| Sinch | بله | بله | بله | خیر | منطقه‌ای EU/US/AU/BR/CA |
| قالب HTTP (SMSEagle / Teltonika / سفارشی) | بله | بله | سفارشی | خیر | بله |
| SMPP v3.4 بومی | بله | خیر | خیر | خیر | بله |
| SNPP بومی (RFC 1861) | بله | خیر | خیر | خیر | بله |
| درگاه صوتی SIP | خیر | بله | بله | بله | بله |
| درگاه سفارشی پیامک و تماس | بله | بله | از طریق نشانی‌های اقدام | خیر | بله |

## پیکربندی در داشبورد

:::steps
### باز کردن تنظیمات سراسری
در Admin Dashboard، بخش **تنظیمات** > **تماس و پیامک** را باز کنید.

### انتخاب ارائه‌دهنده پیامک
کارت **ارائه‌دهنده پیامک** را انتخاب کنید، ارائه‌دهنده خود را برگزینید، جزئیات اتصال و اعتبارنامه‌های آن را وارد کنید و روی **ذخیره** کلیک کنید. فیلدهای محرمانه در حالت ذخیره رمزگذاری می‌شوند و هرگز در پاسخ‌های API برگردانده نمی‌شوند.

### انتخاب ارائه‌دهنده تماس صوتی
کارت **ارائه‌دهنده تماس** را انتخاب کنید و همان ارائه‌دهنده یا یک ارائه‌دهنده تماس صوتی دیگر را برگزینید، اعتبارنامه‌های آن را وارد کنید و روی **ذخیره** کلیک کنید.

### آزمایش تحویل
پیش از مسیریابی زمان‌بندی‌های آنکال محیط عملیاتی، از **ارسال پیامک آزمایشی** و **گرفتن تماس آزمایشی** در همین صفحه برای اطمینان از تحویل سرتاسری استفاده کنید.
:::

### بازنویسی در سطح هر پروژه

پروژه‌ها می‌توانند اعتبارنامه‌های ارائه‌دهنده پیامک یا تماس صوتی خود را بدون تأثیرگذاری بر سایر پروژه‌های روی همان سرور تنظیم کنند. به **تنظیمات پروژه** > **اعلان‌ها** > **کانال‌های اعلان** بروید، یک پیکربندی ارائه‌دهنده اضافه کنید و **کاربرد** را روی **فقط پیامک**، **فقط تماس** یا **تماس و پیامک** قرار دهید. اعتبارنامه ذخیره‌شده فقط به آدرسی فرستاده می‌شود که برای آن وارد شده است: با تغییر آدرس، دوباره خواسته می‌شود.

## بازنویسی با متغیرهای محیطی و Helm

برای استقرارهای GitOps، Terraform یا Kubernetes که اعتبارنامه‌ها را به‌جای PostgreSQL در Secretها ذخیره می‌کنند، متغیرهای `GLOBAL_SMS_PROVIDER` و `GLOBAL_CALL_PROVIDER` را به‌طور مستقل تنظیم کنید. تا زمانی که یکی از آن‌ها تنظیم شده باشد، Admin Dashboard ارائه‌دهنده‌ای را که آن متغیر نام می‌برد و هر اشکالی در تنظیمات آن را نشان می‌دهد. ارائه‌دهنده آنجا تغییر نمی‌کند: متغیر را تغییر دهید و OneUptime را دوباره راه‌اندازی کنید.

:::tabs
@tab Docker Compose
```bash title="config.env"
GLOBAL_SMS_PROVIDER=aws-sns
GLOBAL_SMS_PROVIDER_CONFIG_JSON='{"region":"us-east-1","authenticationType":"Server IAM Role","smsType":"Transactional"}'

GLOBAL_CALL_PROVIDER=telnyx
GLOBAL_CALL_PROVIDER_CONFIG_JSON='{"fromNumber":"+14155550100","connectionId":"123456789"}'
GLOBAL_CALL_PROVIDER_SECRETS_JSON='{"apiKey":"KEY...","publicKey":"..."}'
```
@tab Kubernetes
```yaml title="values.yaml"
smsProvider:
  provider: "aws-sns"
  configJson: '{"region":"us-east-1","authenticationType":"Server IAM Role","smsType":"Transactional"}'

callProvider:
  provider: "telnyx"
  configJson: '{"fromNumber":"+14155550100","connectionId":"123456789"}'
  existingSecret:
    name: oneuptime-call-provider-secret
    secretsKey: secretsJson
```
:::

مقادیر معتبر `GLOBAL_SMS_PROVIDER`:‏ `twilio`، `gateway`، `http-template`، `smpp`، `snpp`، `aws-end-user-messaging`، `aws-sns`، `telnyx`، `vonage`، `plivo`، `azure-acs` و `sinch`.

مقادیر معتبر `GLOBAL_CALL_PROVIDER`:‏ `twilio`، `gateway`، `http-template`، `aws-end-user-messaging`، `telnyx`، `vonage`، `plivo`، `azure-acs`، `sinch` و `sip-voice-gateway`.

> [!NOTE]
> در چارت Helm، مقادیر درون‌خطی `smsProvider.secretsJson` و `callProvider.secretsJson` در Secret با نام `<release>-integrations` ذخیره شده و به‌جای متغیر محیطی ساده پاد، از طریق `secretKeyRef` تزریق می‌شوند. برای کلاسترهای عملیاتی، یک Secret مدیریت‌شده در بیرون را با `existingSecret.name` معرفی کنید.

### احراز هویت با OAuth 2.0 و مبادله توکن برای قالب‌های HTTP

برای درگاه‌های پیامک و تماس صوتی حاکمیتی یا مشمول مقررات که با REST کار می‌کنند و به توکن‌های کوتاه‌عمر نیاز دارند (مانند `client_credentials` در OAuth 2.0 با **Keycloak** یا توکن‌های ورود **Wazo `wazo-auth`**)، `tokenAuthMode` (`oauth2-client-credentials` یا `custom-login`)، `tokenUrl`، `oauth2ClientId` / `oauth2ClientSecret`، `tokenResponseJsonPath` و `tokenHeaderName` را زیر **پیشرفته** در ارائه‌دهنده **قالب HTTP** پیکربندی کنید. برای نمونه‌های کامل JSON، [پیامک و تماس در شبکه ایزوله](/docs/self-hosted/air-gapped-sms-and-calls#احراز-هویت-با-oauth2-و-مبادلهٔ-توکن-قالب-http) را ببینید.

## فراخوان‌های بازگشتی تحویل

ارائه‌دهندگان ابری و محلی، وضعیت تحویل ناهمگام و کلیدهای فشرده‌شده روی صفحه‌کلید تعاملی را با استفاده از نقاط پایانی وب‌هوک امضاشده به OneUptime گزارش می‌دهند:

| ارائه‌دهنده | مسیر فراخوان بازگشتی پیامک | مسیر فراخوان بازگشتی تماس صوتی |
| --- | --- | --- |
| Twilio | `/notification/sms/status-callback/<id>/<token>` | `/notification/call/status-callback/<id>/<token>` |
| AWS End User Messaging / SNS | `/notification/sms/aws-status-callback/<token>` | پیکربندی‌شده از طریق Event Destination |
| Telnyx | `/notification/sms/telnyx-status-callback/<id>/<token>` | `/notification/call/telnyx-status-callback/<id>/<token>` |
| Vonage | `/notification/sms/vonage-status-callback/<id>/<token>` | `/notification/call/vonage-status-callback/<id>/<token>` |
| Plivo | `/notification/sms/plivo-status-callback/<id>/<token>` | `/notification/call/plivo-status-callback/<id>/<token>` |
| Azure Communication Services | `/notification/sms/azure-acs-events/<token>` | `/notification/call/azure-acs-events/<id>/<token>` |
| Sinch | `/notification/sms/sinch-status-callback/<id>/<token>` | `/notification/call/sinch-voice-callback` |
| درگاه صوتی SIP | کاربرد ندارد | `/notification/call/sip-status-callback/<id>/<token>` |

برای **AWS End User Messaging / SNS** و **Azure Communication Services**، ‏OneUptime هنگام ذخیره ارائه‌دهنده، راز گزارش تحویل (`<token>`) را به‌طور خودکار می‌سازد (یا می‌توانید زیر **پیشرفته** یک **راز گزارش تحویل** سفارشی تعیین کنید). برای کپی کردن نشانی فراخوان بازگشتی آماده، تنظیمات ارائه‌دهنده ذخیره‌شده را باز کنید، یا `webhookVerifyToken` (AWS) / `webhookSecret` (Azure) را در `GLOBAL_SMS_PROVIDER_SECRETS_JSON` بدهید.

داشبورد مدیریت این گزارش‌ها را برای ارائه‌دهندهٔ خود سرور می‌خواند. وقتی در یک ساعت پنج پیامک به سه شماره یا بیشتر تحویل نشوند، با اینکه ارائه‌دهنده آن‌ها را پذیرفته است، می‌گوید پیامک ناموفق است، تا وقتی پیامکی از همان شماره تحویل شود. تماس‌هایی که برقرار نشدند هم به همین شکل حساب می‌شوند. برای Twilio کد خطا هم به حساب می‌آید: [تحویل و فراخوان‌های بازگشتی را جداگانه آزمایش کنید](/docs/self-hosted/twilio-integration#۴-تحویل-و-فراخوانهای-بازگشتی-را-جداگانه-آزمایش-کنید) را ببینید.

## گام‌های بعدی

:::cards
- [پیامک و تماس در شبکه ایزوله](/docs/self-hosted/air-gapped-sms-and-calls): راه‌اندازی پیامک، پیجر و تماس صوتی محلی SIP بدون دسترسی به اینترنت.
- [یکپارچه‌سازی Twilio](/docs/self-hosted/twilio-integration): پیکربندی حساب‌ها، صداها و شماره تلفن‌های Twilio.
- [درگاه پیامک و تماس](/docs/self-hosted/sms-and-call-gateway): اتصال به یک درگاه وب‌هوک JSON سفارشی.
- [متریک‌های تحویل اعلان](/docs/self-hosted/notification-delivery-metrics): پایش تأخیر و نرخ موفقیت تحویل به تفکیک ارائه‌دهنده.
:::
