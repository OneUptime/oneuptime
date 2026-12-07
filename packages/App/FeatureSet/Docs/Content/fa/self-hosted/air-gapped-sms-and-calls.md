# پیامک و تماس در شبکه ایزوله

هشداردهی آنکال پیامکی، پیجری و تماس صوتی تعاملی را درون شبکه‌های خصوصی ایزوله، طبقه‌بندی‌شده یا محدود با صفر اتصال خروجی به اینترنت اجرا کنید. OneUptime شامل پروتکل‌های بومی برای مودم‌های سیم‌کارتی محلی، SMSCهای مخابراتی، پیجرهای بیمارستانی و SIP PBXهای محلی است.

:::cards
- [معماری](#معماری): پیامک و تماس صوتی آفلاین چگونه بدون APIهای ابری به پاسخ‌دهندگان آنکال می‌رسند.
- [درگاه‌های پیامک سخت‌افزاری](#درگاههای-پیامک-سختافزاری): ارسال پیامک و برقراری تماس از طریق روترهای سیم‌کارتی SMSEagle یا Teltonika RUTOS.
- [SMPP v3.4 بومی](#smpp-v34-بومی): اتصال مستقیم به SMSC داخلی یا اپراتور روی TCP یا TLS.
- [پیجرهای SNPP بومی](#پیجرهای-snpp-بومی): فراخوانی پاسخ‌دهندگان از طریق پایانه‌های پیجینگ محلی RFC 1861.
- [درگاه صوتی SIP آفلاین](#درگاه-صوتی-sip-آفلاین): برقراری تماس‌های تعاملی DTMF از طریق Wazo Platform، Asterisk، FreePBX، Cisco CUCM یا Avaya.
:::

## معماری

در یک شبکه ایزوله، OneUptime یک بستر ارسال پیامک یا پیجر آفلاین را با کانتینر مستقل **درگاه صوتی SIP** (`oneuptime/sip-voice-gateway`) ترکیب می‌کند. تمام گام‌های شبکه درون LAN یا VPC خصوصی شما باقی می‌مانند و تمامی تبدیل متن به گفتار به‌صورت محلی با Piper ONNX یا eSpeak-NG انجام می‌شود.

```mermaid title="هشداردهی پیامکی و صوتی در شبکه ایزوله"
flowchart TB
    App["برنامه OneUptime"]
    Smpp["SMPP SMSC یا<br/>مودم SMSEagle"]
    SipGw["درگاه صوتی SIP<br/>Piper TTS آفلاین"]
    Pbx["SIP PBX محلی<br/>Asterisk یا CUCM"]
    Phone["تلفن آنکال<br/>پیامک و تماس صوتی"]
    App -->|"SMPP یا HTTP"| Smpp
    App -->|"HTTP امضاشده"| SipGw
    SipGw -->|"SIP و G.711 RTP"| Pbx
    Smpp --> Phone
    Pbx --> Phone
```

## درگاه‌های پیامک سخت‌افزاری

برای ارتباط مستقیم با درگاه‌های سخت‌افزاری سیم‌کارتی محلی روی HTTP یا HTTPS با CA خصوصی، از ارائه‌دهنده **قالب HTTP** استفاده کنید:

- **SMSEagle** (دستگاه‌های NXS، MHD و LXS): پیش‌تنظیم `SMSEagle` را انتخاب کنید، نشانی دستگاه (مانند `https://10.0.0.25`) و توکن دسترسی API خود را وارد کنید. هم از پیامک (`api/v2/messages/sms`) و هم از تماس صوتی TTS/زنگ (`api/v2/calls/tts`) پشتیبانی می‌کند.
- **Teltonika RUTOS** (روترهای سیم‌کارتی RUT241، RUT956 و RUTX11): پیش‌تنظیم `Teltonika` را انتخاب کنید، نشانی روتر را وارد کنید و اعتبارنامه‌های روتر را ارائه دهید.
- **دستگاه‌های HTTP / REST سفارشی**: نشانی، سرآیندها، متد و قالب‌های بدنه JSON یا فرم خود را با متغیرهای `{{to}}`، `{{message}}`، `{{from}}`، `{{acknowledgeUrl}}`، `{{escalateUrl}}` و `{{resolveUrl}}` تعریف کنید.

برای گواهی‌های خودامضای داخلی، گواهی CA داخلی خود را در **گواهی CA سفارشی** (`customCaPem`) جای‌گذاری کنید. تمامی درخواست‌ها از طریق کلاینت HTTP خصوصی با DNS قفل‌شده OneUptime درون شبکه خصوصی شما می‌مانند.

## SMPP v3.4 بومی

با استفاده از کلاینت فرستنده-گیرنده SMPP v3.4 خالص Node در OneUptime، مستقیماً به یک SMSC سازمانی داخلی، هسته LTE/5G خصوصی یا اتصال MPLS اپراتور متصل شوید:

- از TCP (پورت پیش‌فرض `2775`) و TLS (پورت پیش‌فرض `2776`) با تأیید گواهی CA PEM داخلی سفارشی پشتیبانی می‌کند.
- به‌صورت خودکار کدگذاری GSM-7 و UCS-2 Unicode را توافق می‌کند و هشدارهای بلند را به بخش‌های چندتکه به هم پیوسته UDH تقسیم می‌نماید.
- اتصال‌های ماندگار در استخر اتصال را با پیام‌های زنده نگه داشتن `enquire_link` حفظ می‌کند و رسیدهای تحویل بلادرنگ `deliver_sm` (DLR) را برای به‌روزرسانی `SmsLog` و خط زمانی آنکال تجزیه می‌کند.

در **Admin Dashboard** > **تنظیمات** > **تماس و پیامک**، با انتخاب **SMPP** و وارد کردن `host`، `port`، `useTls`، `systemId`، `password`، `fromNumber` و در صورت نیاز `customCaPem` آن را پیکربندی کنید.

## پیجرهای SNPP بومی

برای بیمارستان‌ها، سالن‌های تولید و نیروگاه‌های خدماتی که از پایانه‌های پیجینگ محلی (Spok، Amcom، PageGate) استفاده می‌کنند، زیر کارت **ارائه‌دهنده پیامک** گزینه **SNPP (پیجر)** را انتخاب کنید:

- سطح 1/2 از RFC 1861 (`PAGE`، `MESS`، `SEND`، `QUIT` و به‌صورت اختیاری احراز هویت `LOGI` و اولویت `LEVE`) را روی TCP (پورت `444`) یا TLS پیاده‌سازی می‌کند.
- به شناسه‌های عددی یا حروفی-عددی پیجر که روی شماره تلفن اعلان هر پاسخ‌دهنده تنظیم شده است مسیریابی می‌کند.

## درگاه صوتی SIP آفلاین

کانتینر مستقل **درگاه صوتی SIP** (`packages/SipVoiceGateway`) هر SIP PBX محلی (Wazo Platform، Asterisk، FreePBX، Cisco CUCM، Avaya Aura، 3CX، FreeSWITCH، Kamailio) را بدون هیچ فراخوانی TTS ابری یا CPaaS به یک ارائه‌دهنده صوتی کاملاً تعاملی برای OneUptime تبدیل می‌کند:

- **سیگنالینگ:** SIP مطابق با RFC 3261 روی UDP، TCP یا TLS با احراز هویت Digest از نوع RFC 2617 MD5 و RFC 7616 SHA-256.
- **رسانه:** جریان صوتی RTP مطابق با RFC 3550 با نرخ 8 kHz و کدک‌های G.711 PCMU (`PT 0`) و PCMA (`PT 8`).
- **DTMF تعاملی:** هم بسته‌های `telephone-event` مطابق با RFC 4733 و هم تون‌های صوتی درون‌باند Goertzel را با قطع فوری پخش در حین شنیدن (`1` تأیید، `2` تشدید، `3` برطرف کردن) دریافت می‌کند.
- **تبدیل متن به گفتار آفلاین:** در صورت وجود، از مدل‌های صوتی عصبی محلی Piper ONNX مونت‌شده در `/voices` استفاده می‌کند و در غیر این صورت به‌طور خودکار به موتور چندزبانه داخلی eSpeak-NG بازمی‌گردد.
- **احراز هویت:** تمام درخواست‌های `/call`، `/test`، پیوندهای اقدام و وب‌هوک‌های وضعیت تماس با HMAC-SHA256 (`X-OneUptime-Signature`) امضا می‌شوند.

### استقرار درگاه صوتی SIP

:::tabs
@tab Docker Compose
```bash title="config.env"
COMPOSE_PROFILES=sip-voice-gateway

# SIP Voice Gateway container settings
SIP_VOICE_GATEWAY_SECRET=replace-with-random-hmac-secret
SIP_PBX_HOST=10.0.0.10
SIP_PBX_PORT=5060
SIP_TRANSPORT=udp
SIP_USERNAME=oneuptime-trunk
SIP_PASSWORD=replace-with-sip-password
SIP_FROM_NUMBER=+14155550100

# Route OneUptime voice calls to the sidecar
GLOBAL_CALL_PROVIDER=sip-voice-gateway
GLOBAL_CALL_PROVIDER_CONFIG_JSON='{"gatewayUrl":"http://sip-voice-gateway:3500","fromNumber":"+14155550100"}'
GLOBAL_CALL_PROVIDER_SECRETS_JSON='{"sharedSecret":"replace-with-random-hmac-secret"}'
```
@tab Kubernetes
```yaml title="values.yaml"
sipVoiceGateway:
  enabled: true
  existingSecret:
    name: oneuptime-sip-gateway-secret
    gatewaySecretKey: gatewaySecret
    sipPasswordKey: sipPassword
  sip:
    pbxHost: "10.0.0.10"
    pbxPort: 5060
    transport: udp
    username: "oneuptime-trunk"
    fromNumber: "+14155550100"
  tts:
    engine: auto
    # Optional PVC containing offline Piper .onnx voice models mounted at /voices
    voicesPvcName: ""
  rtp:
    portMin: 10000
    portMax: 10200
    hostNetwork: false

callProvider:
  provider: "sip-voice-gateway"
  configJson: '{"gatewayUrl":"http://oneuptime-sip-voice-gateway:3500","fromNumber":"+14155550100"}'
  existingSecret:
    name: oneuptime-call-provider-secret
    secretsKey: secretsJson
```
:::

> [!TIP]
> اگر SIP PBX شما بیرون از کلاستر Kubernetes اجرا می‌شود و به جریان رسانه UDP RTP دوطرفه مستقیم بدون NAT نیاز دارد، `sipVoiceGateway.rtp.hostNetwork: true` را تنظیم کنید و `sipVoiceGateway.sip.localIp` را روی نشانی IP نودی قرار دهید که از PBX قابل دسترس است.

### نصب صداهای عصبی آفلاین Piper

ایمیج کانتینر به‌صورت پیش‌فرض با **eSpeak-NG** عرضه می‌شود تا تماس‌های صوتی بدون نیاز به فایل اضافی بلافاصله کار کنند. برای گفتار عصبی طبیعی به‌صورت آفلاین، هر فایل مدل `.onnx` از Piper و فایل فراداده متناظر `.onnx.json` آن را در حجم `/voices` قرار دهید (برای نمونه `en_US-lessac-medium.onnx`). مدل‌های شناسایی‌شده را با ارسال درخواست `GET /voices` به کانتینر درگاه بررسی کنید.

## گام‌های بعدی

:::cards
- [ارائه‌دهندگان پیامک و تماس](/docs/self-hosted/sms-and-call-providers): مقایسه هر ۱۳ ارائه‌دهنده ابری و خودمیزبان و مسیریابی ترکیبی.
- [نصب ایزوله (air-gapped)](/docs/installation/air-gapped): بسته‌بندی و انتقال ایمیج‌های کانتینر OneUptime به محیط آفلاین.
- [دسترسی به شبکه خصوصی](/docs/self-hosted/private-network-access): پیکربندی فهرست‌های مجاز و CAهای سفارشی برای نقاط پایانی داخلی.
- [درگاه پیامک و تماس](/docs/self-hosted/sms-and-call-gateway): ساخت آداپتور وب‌هوک JSON سفارشی در صورت نیاز.
:::
