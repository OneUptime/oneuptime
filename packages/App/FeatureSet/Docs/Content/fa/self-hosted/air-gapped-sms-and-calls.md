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

با استفاده از کلاینت فرستنده-گیرنده SMPP v3.4 در OneUptime، مستقیماً به یک SMSC سازمانی داخلی، هسته LTE/5G خصوصی یا اتصال MPLS اپراتور متصل شوید:

- از TCP و TLS با تأیید گواهی CA PEM داخلی سفارشی پشتیبانی می‌کند. بدون `port`، OneUptime با TLS هم به `2775` وصل می‌شود: اگر SMSC شما TLS را روی پورت دیگری، مانند `2776`، می‌پذیرد، `port` را تعیین کنید.
- به‌صورت خودکار کدگذاری GSM-7 و UCS-2 Unicode را توافق می‌کند و هشدارهای بلند را به بخش‌های چندتکه به هم پیوسته UDH تقسیم می‌نماید.
- اتصال‌های ماندگار در استخر اتصال را با پیام‌های زنده نگه داشتن `enquire_link` حفظ می‌کند و رسیدهای تحویل بلادرنگ `deliver_sm` (DLR) را برای به‌روزرسانی `SmsLog` و خط زمانی آنکال تجزیه می‌کند.

در **Admin Dashboard** > **تنظیمات** > **تماس و پیامک**، با انتخاب **SMPP** و وارد کردن `host`، `port`، `useTls`، `systemId`، `password`، `fromNumber` و در صورت نیاز `customCaPem` آن را پیکربندی کنید.

## پیجرهای SNPP بومی

برای بیمارستان‌ها، سالن‌های تولید و نیروگاه‌های خدماتی که از پایانه‌های پیجینگ محلی (Spok، Amcom، PageGate) استفاده می‌کنند، زیر کارت **ارائه‌دهنده پیامک** گزینه **SNPP (پیجر)** را انتخاب کنید:

- سطح 1/2 از RFC 1861 (`PAGE`، `MESS`، `SEND`، `QUIT` و به‌صورت اختیاری احراز هویت `LOGI` و اولویت `LEVE`) را روی TCP (پورت `444`) یا TLS پیاده‌سازی می‌کند.
- به شناسه‌های عددی یا حروفی-عددی پیجر که روی شماره تلفن اعلان هر پاسخ‌دهنده تنظیم شده است مسیریابی می‌کند.

## درگاه صوتی SIP آفلاین

کانتینر مستقل **درگاه صوتی SIP** (`rust/crates/ou-sip-gateway`) هر SIP PBX محلی (Wazo Platform، Asterisk، FreePBX، Cisco CUCM، Avaya Aura، 3CX، FreeSWITCH، Kamailio) را بدون هیچ فراخوانی TTS ابری یا CPaaS به یک ارائه‌دهنده صوتی کاملاً تعاملی برای OneUptime تبدیل می‌کند:

- **سیگنالینگ:** SIP مطابق با RFC 3261 روی UDP، TCP یا TLS با احراز هویت Digest از نوع RFC 2617 MD5 و RFC 7616 SHA-256.
- **رسانه:** جریان صوتی RTP مطابق با RFC 3550 با نرخ 8 kHz و کدک‌های G.711 PCMU (`PT 0`) و PCMA (`PT 8`). درگاه فقط G.711 را می‌شناسد، پس PBX شما باید یکی از این دو قالب را پیشنهاد دهد. درگاه تماسی را که هیچ‌کدام را ندارد رد می‌کند و گزارش آن قالب‌های پیشنهادشده را نام می‌برد.
- **مدت زنگ خوردن:** تلفن فردی که فراخوانده می‌شود 30 ثانیه زنگ می‌خورد. اگر در این مدت کسی پاسخ ندهد، درگاه زنگ را قطع می‌کند و به OneUptime خبر می‌دهد که کسی پاسخ نداد.
- **DTMF تعاملی:** هم بسته‌های `telephone-event` مطابق با RFC 4733 و هم تون‌های صوتی درون‌باند Goertzel را با قطع فوری پخش در حین شنیدن (`1` تأیید، `2` تشدید، `3` برطرف کردن) دریافت می‌کند. تماس می‌گوید که کلید چه کرد، مثلاً اینکه حادثه تأیید شد یا اینکه شما اجازهٔ برطرف کردن آن را ندارید، و سپس پایان می‌یابد. اگر کلیدی کاری انجام ندهد، تماس همین را می‌گوید و دوباره می‌پرسد، حداکثر دو بار. اگر کسی کلیدی را فشار ندهد، همه‌چیز را یک بار دیگر می‌گوید.
- **تبدیل متن به گفتار آفلاین:** برای زبان‌هایی که مدل‌های صوتی عصبی محلی Piper ONNX مونت‌شده در `/voices` صحبت می‌کنند از آن‌ها استفاده می‌کند و برای هر زبان دیگر از eSpeak-NG داخلی. اگر هیچ‌کدام نتواند زبان شخص را بخواند، تماس به انگلیسی صحبت می‌کند.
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

> [!NOTE]
> هر تماس دو پورت از بازه صوتی را به کار می‌گیرد، بنابراین بازه پیش‌فرض (10000 تا 10200) برای 101 تماس هم‌زمان کافی است. وقتی هم‌زمان با افراد بیشتری تماس گرفته شود، تماس بعدی تا یک دقیقه منتظر یک پورت می‌ماند. پس از آن از هر پورت آزاد دیگری استفاده می‌کند و فایروالی که فقط این بازه را عبور می‌دهد ممکن است تماس را بی‌صدا کند. برای بزرگ‌تر کردن بازه، `sipVoiceGateway.rtp.portMin` و `sipVoiceGateway.rtp.portMax` یا در `config.env` مقدارهای `SIP_RTP_PORT_MIN` و `SIP_RTP_PORT_MAX` را تنظیم کنید.

> [!IMPORTANT]
> فقط PBX شما باید به پورت‌های صوتی (10000 تا 10200) دسترسی داشته باشد. در فایروال، این پورت‌ها را تنها برای نشانی PBX باز کنید و اگر PBX تلفن‌ها را وادار می‌کند صدایشان را مستقیم بفرستند (direct media)، برای نشانی تلفن‌های خود نیز باز کنید. درگاه صدا و کلیدها را فقط از نشانی‌ای می‌پذیرد که PBX برای هر تماس اعلام می‌کند. پشت ترجمه نشانی (NAT)، نشانی واقعی را یک بار در آغاز تماس یاد می‌گیرد. هرگاه چیز دیگری را دور بیندازد، در هر تماس یک بار آن را در گزارش خود می‌نویسد. اگر PBX شما می‌تواند صدا را رمزگذاری کند، در `config.env` مقدار `SIP_SRTP_MODE=required` یا `sipVoiceGateway.sip.srtpMode: required` را تنظیم کنید.

### نصب صداهای عصبی آفلاین Piper

ایمیج کانتینر هر دو باینری گفتار عصبی **Piper ONNX** (`piper`) و **eSpeak-NG** را بدون هیچ دانلودی در زمان اجرا در خود جای داده است تا تماس‌های صوتی به‌صورت آفلاین فوراً کار کنند. برای تغییر از eSpeak-NG به صداهای عصبی چندزبانه طبیعی (برای نمونه فرانسوی `fr_FR`، آلمانی `de_DE` یا انگلیسی `en_US`)، فایل‌های جفت‌شده `.onnx` و `.onnx.json` را در `/voices` قرار دهید:

1. جفت‌های بسته صوتی را روی یک میزبان آماده‌سازی متصل به اینترنت دانلود کنید (هر مدل `.onnx` به فایل جانبی `.onnx.json` متناظر خود نیاز دارد):

```bash title="Stage multilingual Piper voices"
mkdir -p ./piper-voices
# French (fr_FR), German (de_DE), and English (en_US) medium neural voices
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/fr/fr_FR/siwis/medium/fr_FR-siwis-medium.onnx
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/fr/fr_FR/siwis/medium/fr_FR-siwis-medium.onnx.json
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/de/de_DE/thorsten/medium/de_DE-thorsten-medium.onnx
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/de/de_DE/thorsten/medium/de_DE-thorsten-medium.onnx.json
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/en/en_US/lessac/medium/en_US-lessac-medium.onnx
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/en/en_US/lessac/medium/en_US-lessac-medium.onnx.json
```

2. پوشه `./piper-voices` را به شبکه ایزوله منتقل کرده و در یک PersistentVolumeClaim کوبرنتیز معرفی‌شده در `sipVoiceGateway.tts.voicesPvcName` قرار دهید (یا فایل‌ها را در حجم `sip-voice-gateway-voices` در Docker Compose کپی کنید؛ بسته‌های صوتی کوچک را می‌توان از طریق ConfigMap نیز مانت کرد):

```yaml title="values.yaml"
sipVoiceGateway:
  enabled: true
  tts:
    engine: auto # or "piper" to emit a diagnostic warning if models are missing
    voicesPvcName: oneuptime-piper-voices
```

3. بررسی کنید که `GET /voices` روی کانتینر درگاه مقادیر `"activeEngine": "piper"` و `"piperBinaryAvailable": true`، مدل‌های شما را در `piperVoices` و فهرست خالی `orphanedPiperVoices` بدون `warning` برمی‌گرداند. OneUptime زبان هر تماس (مانند `fr-FR`، `de-DE` یا `en-US`) را به‌طور خودکار به فایل صوتی متناظر هدایت می‌کند.

### زبان‌های یک تماس

OneUptime به درگاه می‌گوید که به زبان شخصی که با او تماس می‌گیرد چه بگوید، و همان را به انگلیسی هم می‌فرستد. درگاه هرگز یک زبان را با صدای زبانی دیگر نمی‌خواند. هر موتور این زبان‌های OneUptime را صحبت می‌کند:

- **Piper** زبانی را صحبت می‌کند که برای آن صدایی نصب کرده باشید. برای این زبان‌ها صدا وجود دارد: Dansk, Deutsch, English, Español, فارسی, Français, हिन्दी, Italiano, 한국어, Nederlands, Norsk, Português, Русский, Svenska, 中文 (`zh_CN-huayan-medium`).
- **eSpeak-NG** به فایل صدا نیاز ندارد. همه زبان‌های OneUptime را صحبت می‌کند جز 日本語 که کانجی آن را نمی‌خواند.
- برای **日本語** تماس به انگلیسی صحبت می‌کند. برای Piper صداهای ژاپنی وجود دارد، اما به Piper جدیدتری از آنچه در ایمیج است نیاز دارند.

وقتی هیچ‌کدام از موتورها نتواند صحبت کند، برای مثال چون یک فایل صدا خراب است یا دیسک پر است، درگاه تماس نمی‌گیرد. گزارش فراخوان دلیل را می‌گوید و سیاست آنکال ادامه می‌یابد. تا زمانی که گفتار دوباره کار کند، `GET /voices` دلیل را در `warning` و `GET /healthz` در `ttsWarning` نشان می‌دهد.

### ثبت ترانک با SIP REGISTER

به‌صورت پیش‌فرض (`SIP_REGISTER_ENABLED=false`)، درگاه صوتی SIP به‌صورت ترانک همتای IP ایستا کار می‌کند. برای مراکز تلفن مانند **Wazo Platform**، **Asterisk / FreePBX**، **3CX**، **Cisco CUCM** یا **FreeSWITCH** که به اتصال فعال RFC 3261 `REGISTER` نیاز دارند (یا تماس‌های ورودی DID را پشت NAT به یک حساب SIP ثبت‌شده هدایت می‌کنند)، ثبت ترانک را فعال کنید:

```yaml title="values.yaml"
sipVoiceGateway:
  enabled: true
  sip:
    pbxHost: "wazo.internal.gov"
    pbxPort: 5061
    transport: tls
    username: "oneuptime-trunk"
    register:
      enabled: true
      expiresSeconds: 300
      authUsername: "oneuptime-trunk" # optional override when Auth ID differs from username
      contactHost: "" # optional public/NodePort IP for inbound DID routing
```

برای Docker Compose، مقادیر `SIP_REGISTER_ENABLED=true`، `SIP_REGISTER_EXPIRES=300` و به‌صورت اختیاری `SIP_AUTH_USERNAME` و `SIP_PUBLIC_HOST` را در `config.env` تنظیم کنید. وضعیت زنده ثبت (`disabled`، `registering`، `registered`، `failed`)، زمان انقضا و وضعیت افت سلامت در `GET /healthz` و `POST /test` گزارش می‌شود و درگاه هنگام خاموش شدن لغو ثبت منظم با `Expires: 0` ارسال می‌کند.

### وقتی OneUptime به درگاه پاسخ نمی‌دهد

وقتی OneUptime از نو راه‌اندازی می‌شود، برای نمونه هنگام ارتقا، درگاه نیم دقیقه دوباره از آن می‌پرسد. تماس‌گیرنده می‌شنود که پشت خط بماند، و همین که OneUptime پاسخ دهد وصل می‌شود.

اگر در این زمان پاسخ ندهد، تماس‌گیرنده می‌شنود که تماس وصل نمی‌شود و باید بعداً دوباره تلاش کند. درگاه همین که OneUptime دوباره پاسخ دهد تماس را گزارش می‌کند، تا یک روز، و به مالکان سیاست از تماس از دست رفته خبر داده می‌شود. درگاهی که پیش از آن خودش از نو راه‌اندازی شود گزارش را از دست می‌دهد: آن‌گاه فقط لاگ آن از تماس نام می‌برد.

درگاهی که متوقف می‌شود تماس تازه نمی‌پذیرد و می‌گذارد تماس‌های در جریان تا یک دقیقه ادامه یابند. Docker Compose و چارت Helm به آن 90 ثانیه می‌دهند. در Kubernetes، `sipVoiceGateway.terminationGracePeriodSeconds` این زمان را تغییر می‌دهد.

### رسانه صوتی رمزنگاری‌شده (SDES-SRTP)

در کنار SIP روی TLS (`transport: tls`)، درگاه صوتی SIP از **RFC 3711 / RFC 4568 SDES-SRTP** (`AES_CM_128_HMAC_SHA1_80` و `AES_CM_128_HMAC_SHA1_32`) برای رمزنگاری سرتاسری صدای G.711 و ارقام DTMF RFC 4733 در تماس‌های خروجی و پل‌های B2BUA ورودی پشتیبانی می‌کند:

- `off` (پیش‌فرض): حالت ساده `RTP/AVP` برای حداکثر سازگاری با نسخه‌های قبلی.
- `optional`: به‌صورت اختیاری SDES-SRTP پیشنهاد می‌دهد و در صورت نبود پشتیبانی در سمت مقابل به `RTP/AVP` بازمی‌گردد.
- `required`: فقط `RTP/SAVP` پیشنهاد می‌دهد و همتاهای رمزنگاری‌نشده را با `488 Not Acceptable Here` رد می‌کند.

```yaml title="values.yaml"
sipVoiceGateway:
  enabled: true
  sip:
    pbxHost: "pbx.internal.gov"
    pbxPort: 5061
    transport: tls
    srtpMode: required
```

برای Docker Compose مقدار `SIP_SRTP_MODE=required` (یا `optional`) را در `config.env` تنظیم کنید. کلیدهای اصلی درون‌خطی `a=crypto` به‌طور خودکار از گزارش‌ها و پیام‌های خطا حذف می‌شوند.

## احراز هویت با OAuth2 و مبادلهٔ توکن (قالب HTTP)

وقتی یک درگاه داخلی پیامک یا صدا کلیدهای API ثابت با عمر طولانی را نمی‌پذیرد (برای نمونه درگاهی که پشت **Keycloak**، **Authentik** یا **Wazo `wazo-auth`** است)، بخش **پیشرفته** را در ارائه‌دهندهٔ **قالب HTTP** باز کنید و **احراز هویت با توکن** (`tokenAuthMode`) را روی یکی از این‌ها بگذارید:

- **اطلاعات کلاینت OAuth 2.0** (`oauth2-client-credentials`): مقدار `oauth2ClientId` و `oauth2ClientSecret` رمزنگاری‌شده را (با `oauth2Scope` اختیاری) در `tokenUrl` با `application/x-www-form-urlencoded` یا `application/json` با یک توکن مبادله می‌کند.
- **نقطه پایانی ورود سفارشی** (`custom-login`): محتوای دلخواه شما را به شکل JSON یا فرم (`tokenBodyTemplate`) یا اطلاعات ورود HTTP Basic را به `tokenUrl` می‌فرستد و توکن نشست را از هر مسیر تودرتوی JSON بیرون می‌آورد (`tokenResponseJsonPath`، برای نمونه `data.token`).

توکن‌ها برای هر پیکربندی ارائه‌دهنده در حافظهٔ نهان می‌مانند و ۳۰ ثانیه پیش از انقضا تازه می‌شوند. وقتی هشدارهای بسیاری هم‌زمان برسند، همه از یک درخواست توکن استفاده می‌کنند، و اگر نقطهٔ پایانی پیامک یا تماس با HTTP `401` پاسخ دهد، توکن نگه‌داشته‌شده خودکار کنار گذاشته می‌شود و یک بار دیگر تلاش می‌شود. همهٔ درخواست‌های توکن از `customCaPem` و `ssl.trustedCaBundle` کلاستر پیروی می‌کنند، و هم رازهای کلاینت و هم توکن‌های صادرشده از لاگ‌ها و پیام‌های خطا پاک می‌شوند.

```json title="Keycloak OAuth 2.0 client_credentials example (providerConfig)"
{
  "url": "https://sms-api.internal.example.com/v1/messages",
  "tokenAuthMode": "oauth2-client-credentials",
  "tokenUrl": "https://keycloak.internal.example.com/realms/ops/protocol/openid-connect/token",
  "oauth2ClientId": "oneuptime-sms",
  "oauth2Scope": "sms:send",
  "tokenHeaderName": "Authorization",
  "tokenHeaderPrefix": "Bearer "
}
```

```json title="Wazo wazo-auth custom-login example (providerConfig)"
{
  "url": "https://wazo.internal.example.com/api/chatd/1.0/sms",
  "authUsername": "oneuptime-bot",
  "tokenAuthMode": "custom-login",
  "tokenUrl": "https://wazo.internal.example.com/api/auth/0.1/token",
  "tokenContentType": "application/json",
  "tokenBodyTemplate": "{\"backend\":\"wazo_user\",\"expiration\":3600}",
  "tokenResponseJsonPath": "data.token",
  "tokenExpiresInJsonPath": "data.expires_in",
  "tokenHeaderName": "X-Auth-Token",
  "tokenHeaderPrefix": ""
}
```

## گام‌های بعدی

:::cards
- [ارائه‌دهندگان پیامک و تماس](/docs/self-hosted/sms-and-call-providers): مقایسه هر ۱۳ ارائه‌دهنده ابری و خودمیزبان و مسیریابی ترکیبی.
- [نصب ایزوله (air-gapped)](/docs/installation/air-gapped): بسته‌بندی و انتقال ایمیج‌های کانتینر OneUptime به محیط آفلاین.
- [دسترسی به شبکه خصوصی](/docs/self-hosted/private-network-access): پیکربندی فهرست‌های مجاز و CAهای سفارشی برای نقاط پایانی داخلی.
- [درگاه پیامک و تماس](/docs/self-hosted/sms-and-call-gateway): ساخت آداپتور وب‌هوک JSON سفارشی در صورت نیاز.
:::
