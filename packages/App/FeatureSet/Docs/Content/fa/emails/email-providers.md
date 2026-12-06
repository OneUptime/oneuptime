# ارائه‌دهندگان ایمیل

ایمیل‌های OneUptime را به‌جای یک سرور SMTP از راه API مبتنی بر HTTPS یک ارائه‌دهندهٔ ایمیل بفرستید: Amazon SES، SendGrid، Mailgun، Postmark یا Resend. یک پروژه یکی از آن‌ها را برای یک پیکربندی SMTP برمی‌گزیند، و یک نصب خودمیزبان می‌تواند همهٔ ایمیل‌های خودش را از راه یکی از آن‌ها بفرستد. API از راه HTTPS روی پورت ۴۴۳ در دسترس است، پس ایمیل از شبکه‌هایی که پورت‌های SMTP را مسدود می‌کنند هم بیرون می‌رود، و کلید هر ارائه‌دهنده رمزگذاری‌شده ذخیره می‌شود.

:::cards
- [Amazon SES](#amazon-ses): یک کلید دسترسی IAM، یک نقش IAM در حساب AWS شما، یا نقش IAM خود سرور، و منطقه‌ای که فرستندهٔ شما در آن تأیید شده است.
- [SendGrid](#sendgrid): یک کلید API با دسترسی Mail Send.
- [Mailgun](#mailgun): یک کلید API، دامنهٔ ارسال و منطقهٔ آن.
- [Postmark](#postmark): توکن API سرور.
- [Resend](#resend): یک کلید API با دسترسی فرستادن.
- [متغیرهای محیطی](#تعیین-ایمیل-سرور-با-متغیرهای-محیطی): ایمیل یک سرور خودمیزبان را از values در Helm یا `config.env` تعیین کنید.
- [عیب‌یابی](#عیبیابی): رد شدن از سوی هر ارائه‌دهنده چه معنایی دارد.
:::

## انتخاب ارائه‌دهنده

:::tabs
@tab پروژه
در **تنظیمات پروژه** > **اعلان‌ها** > **کانال‌های اعلان**، **تنظیمات بیشتر** را باز کنید و در کارت **پیکربندی‌های SMTP سفارشی** روی **ساخت پیکربندی SMTP** کلیک کنید. در گام **ارائه‌دهنده**، یک **نام** وارد کنید و ارائه‌دهنده را برگزینید. گام بعدی تنظیمات همان ارائه‌دهنده را می‌پرسد، و گام **فرستنده** نیز **ایمیل فرستنده** و **نام فرستنده** را. پس از ذخیره، با **ارسال ایمیل آزمایشی** در ردیف پیکربندی بررسی کنید که کار می‌کند.
@tab نمونهٔ خودمیزبان
در Admin Dashboard، **تنظیمات** را باز کنید، سپس **اعلان‌ها** > **ایمیل‌ها** را. در کارت **تنظیمات سرور ایمیل**، روی **ویرایش سرور** کلیک کنید و ارائه‌دهنده را به‌عنوان **نوع سرور ایمیل** برگزینید. کارت ارائه‌دهنده زیر آن پدیدار می‌شود، مانند **تنظیمات Amazon SES**: روی دکمهٔ ویرایش آن، مانند **ویرایش Amazon SES**، کلیک کنید و تنظیمات ارائه‌دهنده و گام **فرستنده** را پر کنید. تا وقتی همهٔ آنچه لازم است پر نشده، کارت می‌گوید چه چیزی کم است، و هر ایمیل با نام تنظیمی که باید پر شود رد می‌شود. سروری که از روی کد مستقر می‌شود می‌تواند آن‌ها را به‌جای آن با متغیرهای محیطی تعیین کند: [تعیین ایمیل سرور با متغیرهای محیطی](#تعیین-ایمیل-سرور-با-متغیرهای-محیطی) را ببینید.
:::

| ارائه‌دهنده | چه چیزی می‌خواهد | OneUptime به کجا می‌فرستد |
| --- | --- | --- |
| Amazon SES | شناسه کلید دسترسی، کلید دسترسی محرمانه، منطقه | `https://email.<region>.amazonaws.com` (SES API v2) |
| SendGrid | کلید API | `https://api.sendgrid.com/v3/mail/send` |
| Mailgun | کلید API، دامنه، منطقه | `https://api.mailgun.net` یا `https://api.eu.mailgun.net` |
| Postmark | توکن API سرور | `https://api.postmarkapp.com/email` |
| Resend | کلید API | `https://api.resend.com/emails` |

هر ایمیل همراه با بخش متنی‌اش فرستاده می‌شود، و تصویرهایش (لوگوی OneUptime، نماگرفت‌ها) به‌صورت پیوست‌های درون‌خطی. وقتی یک ارائه‌دهنده سرعت فرستادن شما را محدود می‌کند، یا در سمت خودش با خطا روبه‌رو می‌شود، OneUptime پس از مدت انتظاری که ارائه‌دهنده می‌خواهد دوباره تلاش می‌کند؛ هر رد دیگری، همراه با پاسخ ارائه‌دهنده، در گزارش‌های اعلان نگه داشته می‌شود.

## Amazon SES

:::steps
### فرستنده را تأیید کنید

در [کنسول Amazon SES](https://console.aws.amazon.com/ses/)، در منطقه‌ای که از آن خواهید فرستاد، نشانی‌ای را که از آن می‌فرستید یا دامنهٔ آن را زیر **Identities** تأیید کنید. تا وقتی حساب شما در سندباکس SES است، هر گیرنده را هم تأیید کنید، یا دسترسی محیط تولید را درخواست کنید.

### یک کلید دسترسی بسازید

برای OneUptime یک کاربر IAM با سیاستی بسازید که `ses:SendEmail` را روی هویت شما مجاز می‌کند، سپس برای آن کاربر یک کلید دسترسی بسازید:

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Action": "ses:SendEmail",
      "Resource": "arn:aws:ses:us-east-1:123456789012:identity/example.com"
    }
  ]
}
```

یک نصب خودمیزبان روی AWS می‌تواند از کلید بگذرد و به‌جای آن، با همین سیاست، [با نقش IAM سرور وارد شود](#ورود-با-نقش-iam-سرور). پیکربندی یک پروژه هم می‌تواند از کلید بگذرد و [با یک نقش IAM در حساب AWS شما وارد شود](#ورود-با-یک-نقش-iam-در-حساب-aws-شما).

### گام Amazon SES را پر کنید

**نوع احراز هویت** را روی **کلید دسترسی** نگه دارید، **شناسه کلید دسترسی** و **کلید دسترسی محرمانه** را وارد کنید، و در **منطقه** همان منطقه‌ای را بگذارید که هویت شما در آن تأیید شده است، مانند `us-east-1`.
:::

### ورود با نقش IAM سرور

یک نصب خودمیزبان می‌تواند ایمیل‌های خودش را با یک نقش IAM بفرستد، بی‌آنکه کلید دسترسی‌ای در OneUptime نگهداری شود: روی AWS با نقشی که AWS به سرور می‌دهد، و هر جای دیگر با نقشی که با IAM Roles Anywhere به آن وارد می‌شود. اعتبارنامه‌ها ظرف چند ساعت منقضی می‌شوند، و OneUptime پیش از آن اعتبارنامه‌های تازه می‌گیرد. این فقط برای ایمیل‌های خود سرور است: نقش سرور هویت AWS خود سرور است، نه هویت یک پروژه. پیکربندی Amazon SES یک پروژه با کلید دسترسی وارد می‌شود، یا [با یک نقش IAM در حساب AWS شما](#ورود-با-یک-نقش-iam-در-حساب-aws-شما).

سیاست بالا را به نقش بدهید، سپس OneUptime را با آن نقش اجرا کنید:

:::tabs
@tab Amazon EKS
با نقش‌های IAM برای حساب‌های سرویس، نقش را با یک سیاست اعتماد برای ارائه‌دهندهٔ OIDC کلاستر خود بسازید، و بگذارید چارت Helm یک حساب سرویس با ARN نقش بسازد. پادهای app و worker در OneUptime با آن اجرا می‌شوند:

```yaml title="values.yaml"
serviceAccount:
  create: true
  annotations:
    eks.amazonaws.com/role-arn: arn:aws:iam::123456789012:role/oneuptime-ses
```

با EKS Pod Identity، به‌جای آن یک پیوند Pod Identity میان نقش و همان حساب سرویس بسازید، و annotation را حذف کنید.
@tab Amazon ECS
نقش را به‌عنوان **Task role** در تعریف تسک OneUptime تنظیم کنید.
@tab Amazon EC2
نقش را به‌عنوان پروفایل اینستنس به اینستنس متصل کنید. اگر OneUptime در Docker روی اینستنس اجرا می‌شود، محدودیت hop متادیتای اینستنس را به 2 برسانید تا کانتینرها به آن دسترسی داشته باشند:

```bash
aws ec2 modify-instance-metadata-options --instance-id <instance-id> --http-put-response-hop-limit 2 --http-endpoint enabled
```
@tab IAM Roles Anywhere
بیرون از AWS، روی سرورهای خودتان یا در ابری دیگر، سرور از راه IAM Roles Anywhere با یک نقش وارد می‌شود؛ این سرویس یک گواهی X.509 را با اعتبارنامه‌های نقش عوض می‌کند. در IAM Roles Anywhere یک trust anchor برای مرجع صدور گواهی خود و یک پروفایل برای نقش بسازید. سپس ابزار کمکی اعتبارنامهٔ AWS، یعنی `aws_signing_helper`، را همراه با گواهی، کلید خصوصی آن و یک فایل پیکربندی AWS که پروفایلش ابزار کمکی را به‌عنوان `credential_process` خود اجرا می‌کند، در یک پوشه بگذارید:

```ini title="aws/config"
[profile oneuptime]
credential_process = /etc/oneuptime/aws/aws_signing_helper credential-process --certificate /etc/oneuptime/aws/certificate.pem --private-key /etc/oneuptime/aws/private-key.pem --trust-anchor-arn arn:aws:rolesanywhere:us-east-1:123456789012:trust-anchor/TRUST_ANCHOR_ID --profile-arn arn:aws:rolesanywhere:us-east-1:123456789012:profile/PROFILE_ID --role-arn arn:aws:iam::123456789012:role/oneuptime-ses
```

با Docker Compose، پوشه را فقط‌خواندنی mount کنید و فایل و پروفایل را در `docker-compose.override.yml`، کنار `docker-compose.yml`، نام ببرید:

```yaml title="docker-compose.override.yml"
services:
  app:
    environment:
      AWS_CONFIG_FILE: /etc/oneuptime/aws/config
      AWS_PROFILE: oneuptime
    volumes:
      - ./aws:/etc/oneuptime/aws:ro
```

با چارت Helm، پیکربندی، گواهی و کلید آن را از یک Secret با `extraVolumes` و `extraVolumeMounts` mount کنید، `AWS_CONFIG_FILE` و `AWS_PROFILE` را با `extraEnv` تنظیم کنید، و ابزار کمکی را در ایمیجی بگذارید که روی ایمیج OneUptime ساخته شده است: یک Secret حداکثر 1 مگابایت جا دارد. OneUptime ابزار کمکی را بدون shell، با مسیر کاملش، حداکثر 30 ثانیه، و فقط از فایل پیکربندی‌ای اجرا می‌کند که خودش نتواند تغییرش دهد: فایلی که بتواند در آن بنویسد رد می‌شود.
:::

سپس در Admin Dashboard روی **ویرایش Amazon SES** کلیک کنید، **نقش IAM این سرور** را به‌عنوان **نوع احراز هویت** برگزینید، و **منطقه** را وارد کنید. ذخیره کردن آن هر کلید دسترسی‌ای را که پیش‌تر نگهداری شده بود حذف می‌کند.

OneUptime اعتبارنامه‌های سرور را همان‌جایی می‌جوید که SDKهای AWS می‌جویند، به این ترتیب: `AWS_ACCESS_KEY_ID` و `AWS_SECRET_ACCESS_KEY` در محیط آن، پروفایل AWS که `AWS_PROFILE`، `AWS_CONFIG_FILE` یا `AWS_SHARED_CREDENTIALS_FILE` نام می‌برد (کلیدهای آن یا `credential_process` آن)، یک توکن هویت وب (`AWS_ROLE_ARN` و `AWS_WEB_IDENTITY_TOKEN_FILE`)، نقطهٔ پایانی اعتبارنامه‌های کانتینر در Amazon ECS و EKS Pod Identity، و سپس سرویس متادیتای اینستنس EC2 (IMDSv2). وقتی هیچ‌کدام از این سه تنظیم نشده باشد، OneUptime هیچ فایل پیکربندی AWS را نمی‌خواند.

### ورود با یک نقش IAM در حساب AWS شما

پیکربندی Amazon SES یک پروژه می‌تواند با یک نقش IAM در حساب AWS خود شما وارد شود، تا هیچ کلیدی در OneUptime نگهداری نشود. OneUptime با هویت AWS خودش و یک شناسه خارجی که فقط ایمیل پروژهٔ شما از آن استفاده می‌کند وارد نقش می‌شود، و هر نشست یک ساعت طول می‌کشد. سیاست بالا را به نقش بدهید، و یک سیاست اعتماد که حساب AWS مربوط به OneUptime را با آن شناسه خارجی راه بدهد:

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Principal": { "AWS": "arn:aws:iam::123456789012:root" },
      "Action": "sts:AssumeRole",
      "Condition": {
        "StringEquals": {
          "sts:ExternalId": "oneuptime-0123456789abcdef0123456789abcdef"
        }
      }
    }
  ]
}
```

در گام **Amazon SES** پیکربندی، **نقش IAM در حساب AWS شما** را به‌عنوان **نوع احراز هویت** برگزینید. زیر **ARN نقش**، بخش **راه‌اندازی نقش در AWS** **شناسه خارجی** پروژهٔ شما و همین سیاست اعتماد را با حساب OneUptime و شناسهٔ شما در آن، آمادهٔ رونوشت، نشان می‌دهد. نقش را با آن بسازید، **ARN نقش** آن و **منطقه** را وارد کنید، سپس در ردیف پیکربندی روی **ارسال ایمیل آزمایشی** کلیک کنید. ذخیرهٔ نقش هر کلید دسترسی را که پیش‌تر نگهداری شده بود حذف می‌کند.

OneUptime پیش از فرستادن از راه نقش آن را بررسی می‌کند، و هرگز وارد این نقش‌ها نمی‌شود:

- نقشی که سیاست اعتمادش شناسه خارجی پروژهٔ شما را نمی‌خواهد: هر پروژه‌ای که ARN آن را بداند می‌تواند از راه حساب شما ایمیل بفرستد. شرط `sts:ExternalId` را بیفزایید و یک ایمیل آزمایشی بفرستید، که نقش را بی‌درنگ دوباره بررسی می‌کند. این بررسی تقریباً روزی یک بار انجام می‌شود، و در CloudTrail نقش به‌صورت یک `AccessDenied` برای `sts:AssumeRole` دیده می‌شود.
- نقشی در حساب AWS خود OneUptime، هرچه سیاست اعتمادش بگوید. برای فرستادن ایمیل‌های خود سرور از راه حسابی که در آن اجرا می‌شود، به‌جای آن از [نقش IAM سرور](#ورود-با-نقش-iam-سرور) استفاده کنید.

شناسه خارجی از آنِ پروژهٔ شماست و محرمانه نیست. نقش‌های IAM در Cloud Connect از شناسهٔ دیگری استفاده می‌کنند، پس نقشی که برای یکی ساخته شده هرگز به دیگری راه نمی‌دهد. سروری که هویت AWS خودش را ندارد، نه کلید دسترسی Cloud Connect و نه اعتبارنامهٔ AWS، نمی‌تواند وارد هیچ نقشی شود، و گام این را می‌گوید.

## SendGrid

در SendGrid، **Settings > API Keys** را باز کنید و کلیدی با دسترسی **Mail Send** بسازید، و نشانی‌ای را که از آن می‌فرستید (Single Sender Verification) یا دامنهٔ آن را (Domain Authentication) تأیید کنید. کلید را به‌عنوان **کلید API** در گام **SendGrid** وارد کنید.

## Mailgun

در Mailgun، دامنهٔ ارسال خود را بیفزایید و تأیید کنید، مانند `mg.example.com`، سپس یک کلید ارسال برای آن بسازید، یا از کلید API حساب خود استفاده کنید. در گام **Mailgun**، **کلید API** و **دامنه** را وارد کنید، و در **منطقه** همان منطقه‌ای را برگزینید که دامنه در آن ساخته شده است: `EU` برای دامنه‌ای در منطقهٔ EU در Mailgun، و `US` برای بقیه. **ایمیل فرستنده** باید نشانی‌ای در همان دامنه باشد. یک دامنهٔ سندباکس فقط به گیرندگان مجاز خود می‌فرستد.

## Postmark

در Postmark، سروری را که ایمیل می‌فرستد باز کنید، سپس زبانهٔ **API Tokens** آن را، و توکن API سرور را کپی کنید: با توکن حساب نمی‌توان ایمیل فرستاد. آن را به‌عنوان **توکن API سرور** در گام **Postmark** وارد کنید. **ایمیل فرستنده** باید یک امضای فرستندهٔ تأییدشده باشد، یا نشانی‌ای در یک دامنهٔ تأییدشده. تا وقتی Postmark حساب شما را نپذیرفته است، فقط به نشانی‌هایی در دامنهٔ خود شما می‌فرستد.

## Resend

در Resend، دامنهٔ خود را زیر **Domains** بیفزایید و تأیید کنید، سپس زیر **API Keys** یک کلید API با دسترسی فرستادن بسازید. آن را به‌عنوان **کلید API** در گام **Resend** وارد کنید، و **ایمیل فرستنده** را نشانی‌ای در دامنهٔ تأییدشدهٔ خود بگذارید. دامنهٔ آزمایشی خود Resend فقط به نشانی خود شما می‌فرستد.

## تعیین ایمیل سرور با متغیرهای محیطی

یک سرور خودمیزبان که از روی کد مستقر می‌شود می‌تواند از همان ابتدا ایمیل بفرستد، بی‌آنکه چیزی دستی تنظیم شود: تنظیمات ایمیل آن را با متغیرهای محیطی تعیین کنید، از Terraform یا هر چیزی که OneUptime را مستقر می‌کند. وقتی `GLOBAL_EMAIL_SERVER_TYPE` تعیین شده باشد، سرور ایمیل‌های خودش را همان‌طور که متغیرها توصیف می‌کنند می‌فرستد. تنظیماتی که در Admin Dashboard زیر **تنظیمات** و سپس **اعلان‌ها** > **ایمیل‌ها** ذخیره شده‌اند استفاده نمی‌شوند، و آن صفحه این تنظیمات را فقط‌خواندنی نشان می‌دهد، هر فیلد همراه با متغیری که آن را تعیین می‌کند. برای آنکه ایمیل را به‌جای آن در Admin Dashboard تنظیم کنید، `GLOBAL_EMAIL_SERVER_TYPE` را خالی بگذارید. پیکربندی‌های SMTP پروژه‌ها تغییری نمی‌کنند.

| متغیر | مقدار Helm | چه چیزی در آن است |
| --- | --- | --- |
| `GLOBAL_EMAIL_SERVER_TYPE` | `email.serverType` | `custom-smtp`، `sendgrid`، `amazon-ses`، `mailgun`، `postmark` یا `resend`. تنها وقتی تعیین شده باشد، OneUptime متغیرهای دیگر را می‌خواند |
| `GLOBAL_EMAIL_FROM_EMAIL` | `email.fromEmail` | نشانی‌ای که هر ایمیل از آن فرستاده می‌شود |
| `GLOBAL_EMAIL_FROM_NAME` | `email.fromName` | نامی که هر ایمیل با آن فرستاده می‌شود. برای `custom-smtp` و `sendgrid` لازم است |
| `GLOBAL_EMAIL_SMTP_TRANSPORT` | `email.smtp.transport` | `smtp` (وقتی خالی است هم همین)، یا `microsoft-graph` برای فرستادن از راه Microsoft Graph با برنامهٔ OAuth |
| `GLOBAL_EMAIL_SMTP_HOST` | `email.smtp.host` | سرور ایمیل، مانند `smtp.example.com` |
| `GLOBAL_EMAIL_SMTP_PORT` | `email.smtp.port` | پورت آن، مانند `587` |
| `GLOBAL_EMAIL_SMTP_REQUIRE_TLS` | `email.smtp.requireTls` | `true` برای فرستادن فقط از راه اتصال رمزگذاری‌شده با گواهی معتبر، یا `false` (وقتی خالی است هم همین) |
| `GLOBAL_EMAIL_SMTP_AUTH_TYPE` | `email.smtp.authType` | `username-and-password` (وقتی خالی است هم همین)، `oauth` یا `none` |
| `GLOBAL_EMAIL_SMTP_USERNAME` | `email.smtp.username` | صندوق پستی‌ای که با آن وارد می‌شود، برای `oauth` هم. آن را همراه با گذرواژه خالی بگذارید تا بدون ورود فرستاده شود |
| `GLOBAL_EMAIL_SMTP_PASSWORD` | `email.smtp.password`، یا یک Secret که در `email.existingSecret.name` نام برده شده | گذرواژهٔ آن |
| `GLOBAL_EMAIL_SMTP_OAUTH_PROVIDER_TYPE` | `email.smtp.oauth.providerType` | `client-credentials` (وقتی خالی است هم همین) یا `jwt-bearer` |
| `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_ID` | `email.smtp.oauth.clientId` | شناسهٔ کلاینت برنامهٔ OAuth |
| `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET` | `email.smtp.oauth.clientSecret`، یا یک Secret که در `email.existingSecret.name` نام برده شده | رمز کلاینت آن؛ برای `jwt-bearer`، کلید خصوصی آن در قالب PEM |
| `GLOBAL_EMAIL_SMTP_OAUTH_TOKEN_URL` | `email.smtp.oauth.tokenUrl` | نشانی توکن آن |
| `GLOBAL_EMAIL_SMTP_OAUTH_SCOPE` | `email.smtp.oauth.scope` | scope آن |
| `GLOBAL_EMAIL_SENDGRID_API_KEY` | `email.sendgrid.apiKey`، یا یک Secret که در `email.existingSecret.name` نام برده شده | کلید API سرویس SendGrid |
| `GLOBAL_EMAIL_AMAZON_SES_AUTHENTICATION_TYPE` | `email.amazonSes.authenticationType` | `access-key` (وقتی خالی است هم همین)، یا `server-iam-role` برای ورود با نقش IAM سرور |
| `GLOBAL_EMAIL_AMAZON_SES_ACCESS_KEY_ID` | `email.amazonSes.accessKeyId` | شناسهٔ کلید دسترسی |
| `GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY` | `email.amazonSes.secretAccessKey`، یا یک Secret که در `email.existingSecret.name` نام برده شده | کلید دسترسی مخفی آن |
| `GLOBAL_EMAIL_AMAZON_SES_REGION` | `email.amazonSes.region` | منطقه‌ای که فرستندهٔ شما در آن تأیید شده، مانند `us-east-1` |
| `GLOBAL_EMAIL_MAILGUN_API_KEY` | `email.mailgun.apiKey`، یا یک Secret که در `email.existingSecret.name` نام برده شده | کلید API سرویس Mailgun |
| `GLOBAL_EMAIL_MAILGUN_DOMAIN` | `email.mailgun.domain` | دامنهٔ ارسال، مانند `mg.example.com` |
| `GLOBAL_EMAIL_MAILGUN_REGION` | `email.mailgun.region` | `us` (وقتی خالی است هم همین) یا `eu` |
| `GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN` | `email.postmark.serverToken`، یا یک Secret که در `email.existingSecret.name` نام برده شده | توکن API سرور در Postmark |
| `GLOBAL_EMAIL_RESEND_API_KEY` | `email.resend.apiKey`، یا یک Secret که در `email.existingSecret.name` نام برده شده | کلید API سرویس Resend |

تنها متغیرهایی به کار می‌روند که نوع سرور می‌خواند: متغیرهای `GLOBAL_EMAIL_SMTP_` برای `custom-smtp`، و متغیرهای خود هر ارائه‌دهنده برای همان ارائه‌دهنده. لاگ سرور و Admin Dashboard هر متغیر دیگری را که تعیین شده، به‌عنوان استفاده‌نشده نام می‌برند.

با Helm آن‌ها را زیر `email` در values خود تعیین کنید. برای آنکه گذرواژه یا کلید در valuesی که Helm با هر release ذخیره می‌کند نماند، آن را در یک Secret از آنِ خودتان بگذارید و همان Secret را در `email.existingSecret.name` نام ببرید. چارت آن را از کلیدی می‌خواند که در `email.existingSecret.key` نام برده شده، وگرنه از کلیدی که به نام آن است: `smtpPassword`، `smtpOAuthClientSecret`، `sendgridApiKey`، `amazonSesSecretAccessKey`، `mailgunApiKey`، `postmarkServerToken` یا `resendApiKey`.

```bash
kubectl create secret generic oneuptime-email --namespace oneuptime \
  --from-literal=smtpPassword=YOUR_SMTP_PASSWORD
```

```yaml
email:
  serverType: custom-smtp
  fromEmail: alerts@example.com
  fromName: OneUptime
  smtp:
    host: smtp.example.com
    port: 587
    requireTls: true
    username: alerts@example.com
  existingSecret:
    name: oneuptime-email
```

چارت مقدارهای دیگر `email` را بدون `email.serverType`، تنظیماتی را بدون گذرواژه یا کلیدی که می‌خوانند، گذرواژه یا کلیدی را که هم در values و هم در یک Secret داده شده، و Secretی را که تنظیمات چیزی از آن نمی‌خوانند، نمی‌پذیرد. با Terraform همین مقدارها را روی یک `helm_release` تعیین کنید و گذرواژه یا کلید را به‌عنوان مقداری حساس بدهید.

با Docker Compose، تنظیمات `GLOBAL_EMAIL_` را در `config.env` تعیین کنید و سپس `npm run start` را اجرا کنید تا کانتینرها دوباره ساخته شوند.

OneUptime متغیرها را هنگام شروع می‌خواند. اگر یکی از آن‌ها نادرست باشد، مثلاً پورتی که عدد نیست یا گذرواژه‌ای که داده نشده، سرور تا وقتی درست نشده هیچ ایمیلی نمی‌فرستد؛ لاگ سرور، تنظیمات ایمیل در Admin Dashboard و چک‌لیست `/admin/setup` نام متغیر را می‌گویند. گذرواژه‌ها و کلیدها هرگز نشان داده نمی‌شوند. برای تغییر تنظیمات، متغیرها را تغییر دهید و OneUptime را دوباره راه‌اندازی کنید: Admin Dashboard آن‌ها را تغییر نمی‌دهد.

## ببینید سرور چه فرستاده است

در یک سرور خودمیزبان، **تنظیمات** > **اعلان‌ها** > **ایمیل‌ها** در Admin Dashboard با کارت **گزارش ایمیل‌ها** تمام می‌شود. این کارت هر ایمیلی را که سرور با تنظیمات خودش فرستاده و به هیچ پروژه‌ای تعلق ندارد، مانند بازنشانی گذرواژه، پیوند ورود یا دعوت‌نامه، و هر ایمیلی را که نتوانسته بفرستد، حتی ایمیل یک پروژه، فهرست می‌کند: برای چه کسی رفت، کی، چه بود و سرویس ایمیل چه پاسخی داد.

- **فقط ایمیل‌های ناموفق** را روشن کنید تا فقط ایمیل‌هایی را ببینید که فرستاده نشدند.
- ایمیلِ فرستاده‌شدهٔ یک پروژه در گزارش‌های خود آن پروژه است، نه این‌جا. ایمیلی که از راه سرور ایمیل خود یک پروژه فرستاده شود هرگز این‌جا نیست.
- این گزارش هرگز خود پیام را نگه نمی‌دارد، چون بازنشانی گذرواژه یا پیوند ورود هر کسی را که آن را داشته باشد راه می‌دهد. پیوندی که در موضوع باشد به شکل `[link]` نگه داشته می‌شود.
- فقط مدیران اصلی می‌توانند آن را بخوانند. هر ایمیل ۳۰ روز نگه داشته می‌شود.

## باخبر شدن وقتی ایمیل یا پراب‌ها از کار می‌افتند

وقتی ایمیل سرور از کار بیفتد، هیچ پراب سراسری گزارش ندهد، یک پراب سراسری عقب بماند (مانیتورهایش کمتر از مقدار تنظیم‌شده بررسی یا دستگاه‌های شبکه‌اش کمتر سرکشی شوند)، یا رونوشت‌های App دیگر کار پراب‌ها را به آن‌ها ندهند (چند دقیقه به بیشتر درخواست‌های کار آن‌ها پاسخ «مشغول» بدهند)، OneUptime به مدیران اصلی خبر می‌دهد، و یک بار دیگر وقتی همه‌چیز درست شود. سروری که همهٔ پراب‌هایش سفارشی‌اند هم از رونوشت‌های App باخبر می‌شود. جای آن را در کارت **اعلان‌های قطعی** در همین صفحه برگزینید:

- **پوش به دستگاه‌های مدیران ارشد** یک اعلان پوش به هر دستگاهی می‌فرستد که مدیر اصلی‌ای در آن وارد اپ OneUptime شده است. تا وقتی خاموشش نکنید روشن است.
- **پیامک به این شماره** از راه تنظیمات پیامک خود سرور یک پیامک می‌فرستد.
- The **Admin Notification Email** hears about everything but email itself.
- When none of these takes a message, such as on a new server whose push reaches no device yet, each master admin's own email address gets it, unless it is about email.

A message never goes through the channel that stopped, so a message about email never goes by email, and never through a channel the server can't send through right now. A change is told at most once an hour for each, and a thing that stays broken once a day, with for how long. Project members are never told.

پیامی دربارهٔ رونوشت‌های App نام آن‌ها را می‌برد، می‌گوید چه مدت است که کار پراب‌ها را به آن‌ها نمی‌دهند، و به چند پراب. اینکه دوباره کار را پخش می‌کنند فقط وقتی گزارش می‌شود که نیم ساعت هیچ‌کدام درخواستی را رد نکرده باشد، پس رونوشتی که پیوسته می‌ایستد و دوباره راه می‌افتد فقط یک بار گزارش می‌شود. سلامت OneUptime در داشبورد مدیریت آن‌ها را زیر **تقسیم کار بین پراب‌ها** نشان می‌دهد، با زمان شروعش، در منطقه زمانی و قالب ساعت خودتان.

A [custom notification channel](/docs/self-hosted/custom-notification-channels#when-a-channel-stops-delivering) that is on and stops delivering pages is told of too, the **ایمیل اعلان مدیریت** included, and once more when the channels deliver again. The message names the channel and why, such as HTTP 503, never its URL.

OneUptime tells them too, the same way, when a global Runner stops heartbeating. The message names the one that went offline, or says how many did, and whether runbook steps still run on another global Runner. A global Runner counts as offline once it has not heartbeated for 5 minutes, never for the minutes OneUptime itself was down, and as back once it heartbeats again, 6 minutes after it went offline at the soonest, so one that keeps stopping and starting is told of once. See [When a global Runner stops heartbeating](/docs/runbooks/agents#when-a-global-runner-stops-heartbeating).

The server's own SMS, phone calls, push notifications, WhatsApp and Telegram are told of too when they stop going out, never through the one that stopped. A message about SMS or calls gives Twilio's error code and what it means.

A backup that fails, or none made for a week, is told of too, as **Server Setup** in the Admin Dashboard says it, and so is anything else OneUptime Health finds to fix: once two checks have seen it, once a day while it stays, and once it is fixed, with how long it lasted. What a capacity email already told every master admin is not emailed to them again.

Under its choices, the card lists everything it tells, when it last did, and where its next message goes. It says how many devices push reaches, and warns when nobody would be told that email stopped. **Send Test** sends a test through every way chosen, and says what each did.

### A weekly summary

On Monday mornings, between 08:00 and 09:00 server time, each master admin and the **Admin Notification Email** get one email that sums up the week of OneUptime Health:

- each day's health score: the share of its checks with nothing to fix;
- what is still open, and what opened and cleared in the week, what needs fixing first and then the longest: five of them, each with a link to the page it is fixed on, and a link to OneUptime Health for the rest;
- what runs out within 30 days at its rate, such as a ClickHouse disk or Valkey's memory;
- a newer release of OneUptime, when one is out.

It is sent only when there is something to say: a week with nothing open, nothing that opened or cleared and nothing running out sends nothing. To stop it, turn **Weekly Health Digest** off on the **Outage Notifications** card. Until a master admin chooses, it is on for a self-hosted server and off on OneUptime Cloud.

### Send them somewhere else too

Under **Alert Destinations**, below the **Outage Notifications** card, add up to 10 places every outage notification also goes, so the people who look after OneUptime hear of it where they already work:

- **Webhook**: each event is posted as JSON to the URL, signed with a shared secret. See [A webhook's events](#a-webhooks-events).
- **Slack** and **Microsoft Teams**: a channel's incoming webhook, or the URL of a Teams workflow that posts to one. The message says what the email says, with links to OneUptime Health and to the guide.
- **PagerDuty**: the Events API v2 integration key of a service, in the US or EU region. Each thing opens one incident, resolved when it is over.
- **Opsgenie**: the key of a team's API integration, in the US or EU region. Each thing opens one alert, closed when it is over.
- **Another OneUptime or OneUptime Cloud**: its URL and an API key of the project to open alerts in.
- **A project on this server**.

Prefer another OneUptime or OneUptime Cloud to a project on this server. When this server is down, a project on it is down too, and it pages its on-call through this server's own email, SMS, calls and push. So a project on this server is never sent a message about what would stop it paging: this server's email, SMS, calls, push, WhatsApp, Telegram, custom notification channels, background work, Valkey or PostgreSQL connections.

A OneUptime project gets an alert for each thing, at the project's most severe alert severity, labelled `oneuptime-server`, so the project's alert on-call rules can page whoever they name for that label. Give an on-call policy's ID to page that policy too. The alert is resolved when the thing is over.

A destination that does not take a message keeps no other from getting it. When one destination took it, the master admins' own email does not get it. A resolve that a destination does not take is sent again 5 minutes later. **Send Test** on a destination's row sends it a test, resolved at once where it opens an incident or an alert, and says whether it arrived and, if not, what the receiver answered.

#### A webhook's events

Each event is a `POST` of JSON:

```json
{
  "event": "opened",
  "findingKey": "clickhouse-disk-default",
  "level": "fix",
  "title": "ClickHouse disk",
  "words": "The disk default is 93% full.",
  "fix": "Give the disk more space, or turn on automatic pruning.",
  "adminUrl": "https://oneuptime.example.com/admin/health/clickhouse",
  "guideUrl": null,
  "server": "oneuptime.example.com",
  "at": "2026-12-05T10:00:00.000Z",
  "openedAt": "2026-12-05T09:50:00.000Z"
}
```

- `event` is `opened`, `reminder` (once a day while the thing lasts), `cleared` or `test`.
- `findingKey` names the thing: a finding of OneUptime Health, or `outage:` and what stopped, such as `outage:email`.
- `level` is `fix` or `warn`. `fix` says what to do, and is empty when `words` says it.
- `adminUrl` opens the page where the thing is fixed, or OneUptime Health. `guideUrl` opens its guide, or is `null`.
- The `X-OneUptime-Event` header names the event too, such as `server-alert.opened`.
- The `X-OneUptime-Signature` header is `sha256=` and the HMAC-SHA256 of the body, in hex, keyed with the shared secret. Check it against the body as it arrived before you act on the event:

```javascript
const crypto = require("crypto");

function isFromOneUptime(rawBody, signatureHeader, secret) {
  const expected =
    "sha256=" +
    crypto.createHmac("sha256", secret).update(rawBody).digest("hex");

  return (
    typeof signatureHeader === "string" &&
    signatureHeader.length === expected.length &&
    crypto.timingSafeEqual(Buffer.from(signatureHeader), Buffer.from(expected))
  );
}
```

Answer with a 2xx once you have the event. A receiver that answers 429 or a 5xx is sent it again, at most twice, after 1 second and then 2, or after its `Retry-After` when it gives one, up to 5 seconds.

## عیب‌یابی

ایمیل آزمایشی‌ای که فرستاده نشود، دلیلش را می‌گوید. برای هر ایمیل دیگر، زبانهٔ **ایمیل** در **تنظیمات پروژه** > **اعلان‌ها** > **گزارش‌های اعلان** را باز کنید و در ردیف آن **مشاهده پیام وضعیت** را برگزینید.

:::details "Amazon SES needs a verified identity in …"
**ایمیل فرستنده**، یا دامنهٔ آن، در منطقه‌ای که در پیکربندی تنظیم شده تأیید نشده است، یا حساب در سندباکس SES است و گیرنده تأیید نشده است. آن را در همان منطقه تأیید کنید، یا دسترسی محیط تولید را درخواست کنید.
:::

:::details "Amazon SES does not recognize the access key" یا "did not accept the request's signature"
**شناسه کلید دسترسی** را بررسی کنید، و اینکه کلید در IAM فعال است، و اینکه **کلید دسترسی محرمانه** همانی است که همراه آن ساخته شده است. وقتی ساعت سرور نادرست باشد هم امضا رد می‌شود.
:::

:::details "The access key may not send with Amazon SES"
سیاست کاربر IAM اجازهٔ `ses:SendEmail` را روی هویت شما نمی‌دهد. سیاست بالا را بیفزایید.
:::

:::details "This server has no AWS credentials"
سرور با نقش IAM خود وارد می‌شود، اما AWS هیچ اعتبارنامه‌ای به آن نمی‌دهد. آن را با نقش اجرا کنید، همان‌طور که [ورود با نقش IAM سرور](#ورود-با-نقش-iam-سرور) نشان می‌دهد، سپس پادها یا تسک‌های OneUptime را دوباره راه‌اندازی کنید: هر پاد تنظیمات نقش خود را هنگام شروع می‌گیرد. در Docker روی Amazon EC2، پیام همچنین می‌گوید چه زمانی محدودیت hop متادیتای اینستنس بیش از حد پایین است.
:::

:::details "This server's IAM role may not send with Amazon SES" یا "did not let this server assume the role"
سیاست نقش اجازهٔ `ses:SendEmail` را روی هویت شما نمی‌دهد: سیاست بالا را بیفزایید. یا روی Amazon EKS، سیاست اعتماد نقش اجازهٔ `sts:AssumeRoleWithWebIdentity` را برای ارائه‌دهندهٔ OIDC کلاستر شما و حساب سرویس OneUptime نمی‌دهد.
:::

:::details "This role lets OneUptime sign in without this config's external ID" یا "This role is in this OneUptime's own AWS account"
OneUptime از راه این نقش نمی‌فرستد، همان‌طور که [ورود با یک نقش IAM در حساب AWS شما](#ورود-با-یک-نقش-iam-در-حساب-aws-شما) می‌گوید. شرط `sts:ExternalId` را که **راه‌اندازی نقش در AWS** در پیکربندی نشان می‌دهد به سیاست اعتماد نقش بیفزایید، یا نقش را در حساب AWS خودتان بسازید، سپس یک ایمیل آزمایشی بفرستید.
:::

:::details "Mailgun has no domain … in its US region"
دامنه در منطقه‌ای که پیکربندی به آن می‌فرستد نیست. **دامنه** را بررسی کنید، و اگر دامنه در منطقهٔ EU ساخته شده است، **منطقه** را روی `EU` بگذارید.
:::

:::details "is not a confirmed sender signature in Postmark" یا "is not a verified domain in Resend"
**ایمیل فرستنده** را در داشبورد ارائه‌دهنده به‌عنوان فرستنده تأیید کنید، یا دامنهٔ آن را تأیید کنید.
:::

:::details "did not accept the API key" یا "did not accept the server API token"
کلید روی پیکربندی را بررسی کنید: کلید SendGrid به دسترسی Mail Send نیاز دارد، کلید ارسال Mailgun فقط برای دامنهٔ خودش کار می‌کند، Postmark به توکن سرور نیاز دارد، و کلید Resend به دسترسی فرستادن.
:::

## گام‌های بعدی

:::cards
- [SMTP](/docs/emails/smtp): به‌جای آن از راه سرور ایمیل خودتان یا Microsoft 365 بفرستید.
- [مشترکان و اعلامیه‌ها](/docs/status-pages/subscribers): با پیکربندی SMTP پروژه به مشترکان صفحهٔ وضعیت ایمیل بفرستید.
:::
