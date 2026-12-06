# Docker Compose

Docker Compose से एक ही Linux सर्वर पर पूरा, मुफ़्त OneUptime इंस्टेंस चलाएँ। यह पेज आपको एक नए सर्वर से चलते हुए इंस्टेंस तक ले जाता है, फिर HTTPS, प्रोडक्शन के लिए मज़बूती, बैकअप, अपडेट और हटाने के बारे में बताता है। इसके बजाय OneUptime के अपने कोड पर काम करने के लिए देखें [स्थानीय विकास](/docs/installation/local-development)।

:::cards
- [OneUptime इंस्टॉल करें](#oneuptime-इंस्टॉल-करें): नए सर्वर से आपके पहले खाते तक, पाँच चरणों में।
- [HTTPS सेट अप करें](#https-सेट-अप-करें): OneUptime को सर्टिफ़िकेट लेने दें, या आगे अपनी ख़ुद की प्रॉक्सी लगाएँ।
- [प्रोडक्शन चेकलिस्ट](#प्रोडक्शन-चेकलिस्ट): असली ट्रैफ़िक आने से पहले क्या तय करना है।
- [OneUptime अपडेट करें](#oneuptime-अपडेट-करें): नवीनतम रिलीज़ पर जाएँ।
:::

## यह कैसे काम करता है

Docker Compose, OneUptime के हर हिस्से को आपके सर्वर पर कंटेनर के रूप में चलाता है। सारा ट्रैफ़िक `ingress` कंटेनर से आता है, जो उसे `app` तक भेजता है। ऐप अपना डेटा PostgreSQL, ClickHouse और Valkey में रखता है। साथ आने वाला प्रोब आपके मॉनिटरों की जाँच चलाता है और ingress के ज़रिए नतीजे वापस भेजता है।

```mermaid title="Docker Compose डिप्लॉयमेंट"
flowchart TB
    Users["उपयोगकर्ता<br/>और एजेंट"]
    Proxy["आपकी रिवर्स<br/>प्रॉक्सी,<br/>वैकल्पिक"]
    Targets["आपकी मॉनिटर की<br/>जाने वाली साइटें"]
    subgraph Server["आपका सर्वर"]
        Ingress["ingress"]
        App["app"]
        Probe["probe-1"]
        Runner["global-runner"]
        subgraph Data["डेटा स्टोर"]
            direction LR
            PG[("postgres")]
            CH[("clickhouse")]
            VK[("valkey")]
        end
    end
    Users -->|HTTPS| Proxy
    Proxy -->|HTTP| Ingress
    Users -.->|"प्रॉक्सी<br/>के बिना"| Ingress
    Ingress --> App
    App --> PG
    App --> CH
    App --> VK
    Probe -->|नतीजे| Ingress
    Runner -->|जॉब| App
    Probe -->|जाँच| Targets
    Data ~~~ Probe
    Data ~~~ Runner
```

| सेवा | इमेज | यह क्या करती है |
| --- | --- | --- |
| `ingress` | `oneuptime/nginx` | पोर्ट 80 और 443 पर सारा ट्रैफ़िक लेती है और उसे ऐप तक भेजती है। जब OneUptime सर्टिफ़िकेट संभालता है, तब HTTPS देती है। |
| `app` | `oneuptime/app` | डैशबोर्ड, API, स्थिति पृष्ठ, टेलीमेट्री इनजेस्ट और बैकग्राउंड वर्कर। |
| `probe-1` | `oneuptime/probe` | एक ग्लोबल प्रोब जो आपके मॉनिटरों की जाँच चलाता है। यह होस्ट का नेटवर्क इस्तेमाल करता है। |
| `global-runner` | `oneuptime/runner` | साथ आने वाला ग्लोबल Runner, जो हर प्रोजेक्ट के लिए रनबुक के JavaScript चरण और OneUptime AI के कोड सुधार चलाता है। |
| `postgres` | `postgres:17` | कॉन्फ़िगरेशन और स्थिति: मॉनिटर, घटनाएं, उपयोगकर्ता। `postgres` वॉल्यूम में रखा जाता है। |
| `clickhouse` | `clickhouse/clickhouse-server:26.7.38.18` | टेलीमेट्री: लॉग, मेट्रिक्स, ट्रेस और एक्सेप्शन। `clickhouse` वॉल्यूम में रखी जाती है। |
| `valkey` | `valkey/valkey:9.1-alpine` | कैश और क्यू। यह डिस्क पर कुछ नहीं रखती, जब तक आप `VALKEY_APPEND_ONLY=yes` सेट न करें, जिससे क्यू में रखे जॉब और स्वीकार की गई टेलीमेट्री रीस्टार्ट के बाद भी `valkey` वॉल्यूम में बने रहते हैं। |

A new install runs `postgres:17`: `npm start` sets `POSTGRES_VERSION=17` in `config.env` before PostgreSQL first starts. An install whose `config.env` has no `POSTGRES_VERSION` runs `postgres:15` until `npm run upgrade-postgres` moves it to PostgreSQL 17 and the `postgres-17` volume, as [Move PostgreSQL to a newer major version](#move-postgresql-to-a-newer-major-version) describes. The standalone quickstart runs `postgres:15`.

> [!NOTE]
> `valkey` सेवा [Valkey](https://valkey.io) चलाती है, जो Redis 7.2 का BSD लाइसेंस वाला फ़ोर्क है, और `config.env` की `VALKEY_*` सेटिंग्स से कॉन्फ़िगर होती है। Redis प्रोटोकॉल वाला कोई भी सर्वर काम करता है — चाहें तो `VALKEY_HOST` को किसी मैनेज्ड Redis की ओर करें। 13.0.0 तक इन सेटिंग्स के नाम `REDIS_*` थे; पुराने नाम अब भी पढ़े जाते हैं, कंटेनर अब भी होस्टनेम `redis` पर जवाब देता है, और `npm run update` उन्हें दोबारा नहीं लिखता, इसलिए पुराने `config.env` में बदलाव की ज़रूरत नहीं है।

बड़े पैमाने के प्रोडक्शन के लिए, या जब आपको हाई अवेलेबिलिटी चाहिए, इसके बजाय Kubernetes पर [Helm चार्ट](https://artifacthub.io/packages/helm/oneuptime/oneuptime) इस्तेमाल करें: Docker Compose एक सर्वर पर हर सेवा की एक ही कॉपी चलाता है। See [Move OneUptime](/docs/installation/move) to carry an installation over, with its data and its keys.

## ज़रूरतें

सर्वर का आकार इस हिसाब से चुनें कि आप उस पर क्या चलाएँगे। मेमोरी और डिस्क टेलीमेट्री (लॉग, मेट्रिक्स, ट्रेस) तय करती है; अपनी मात्रा पता चलने पर [साइज़िंग और क्षमता नियोजन](/docs/installation/sizing) देखें।

| | सुझाया गया | होमलैब के लिए न्यूनतम |
| --- | --- | --- |
| **मेमोरी** | 16 GB | 8 GB |
| **CPU** | 8 कोर | 4 कोर |
| **डिस्क** | 400 GB | 20 GB |
| **सिस्टम** | Ubuntu 22.04, या Debian, Ubuntu या RHEL पर आधारित कोई दूसरा Linux | वही |
| **आर्किटेक्चर** | x86-64 (`amd64`) या ARM (`arm64`) | वही |

होमलैब के लिए न्यूनतम निजी और प्रयोग वाले इस्तेमाल के लिए ठीक है — कुछ लोग OneUptime को Raspberry Pi पर चलाते हैं।

Docker keeps OneUptime's databases under its data root, `/var/lib/docker`, on the system disk unless you move it. When the server's large disk is another one, see [Put OneUptime's data on its own disk](#put-oneuptimes-data-on-its-own-disk) before the first start.

आपको ये भी चाहिए:

- **Docker**, **Docker Compose v2** प्लगइन (`docker compose` कमांड) के साथ।
- **Git**, OneUptime लाने के लिए।
- **Node.js और npm**, जो Docker Compose को लपेटने वाली `npm start` और `npm run update` स्क्रिप्ट चलाते हैं।
- सर्वर पर **ख़ाली पोर्ट 80 और 443**। नीचे की तालिका होस्ट पर OneUptime के इस्तेमाल किए हर पोर्ट की सूची देती है।

| होस्ट पोर्ट | किसके द्वारा इस्तेमाल | सेटिंग | किस काम का |
| --- | --- | --- | --- |
| 80 | `ingress` | `ONEUPTIME_HTTP_PORT` | डैशबोर्ड, API, टेलीमेट्री इनजेस्ट और Let's Encrypt सत्यापन। |
| 443 | `ingress` | `STATUS_PAGE_HTTPS_PORT` | जब OneUptime सर्टिफ़िकेट संभालता है तब आपके इंस्टेंस के लिए HTTPS, और कस्टम डोमेन पर स्थिति पृष्ठ और डैशबोर्ड के लिए। |
| 5400 | `postgres` | `DATABASE_PUBLISHED_PORT` | `npm run backup` और `restore.sh` को सर्वर से ही PostgreSQL तक पहुँचने देता है। यह सिर्फ़ `127.0.0.1` पर प्रकाशित है। |
| 3874 | `probe-1` | `GLOBAL_PROBE_1_PORT` | प्रोब का अपना सर्वर। सर्वर के बाहर किसी को इसकी ज़रूरत नहीं। |

इंस्टॉलेशन का एक [वीडियो वॉकथ्रू](https://youtu.be/j1SWmMW2oL4) भी है।

## OneUptime इंस्टॉल करें

नए Ubuntu, Debian या RHEL-आधारित सर्वर पर एक ही कमांड आपके लिए नीचे के चरण चला सकती है। यह Docker, Git और Node.js इंस्टॉल करती है जहाँ वे नहीं हैं, release ब्रांच को `oneuptime` फ़ोल्डर में क्लोन करती है, वह पता पूछती है जिससे लोग OneUptime खोलेंगे, और `npm start` चलाती है:

```bash
curl -fsSL https://oneuptime.com/install.sh | bash
```

यह एडमिन खाते का ईमेल और पासवर्ड और आपका मेल सर्वर भी पूछती है; इनमें से किसी को भी Enter दबाकर छोड़ा जा सकता है। OneUptime चालू होने के बाद यह `npm run finish-setup` चलाती है। यह एडमिन खाता, HTTPS, ईमेल (एडमिन को एक टेस्ट ईमेल भेजकर), प्रोब और बैकअप जाँचता है, और जो अपने-आप आता है, जैसे Let's Encrypt का सर्टिफ़िकेट, उसके लिए कुछ मिनट रुकता है। अंत में यह एक सारांश देता है, जो बताता है कि जो भी काम पूरा नहीं हुआ है उसके लिए क्या करना है। फिर से जाँचने के लिए `oneuptime` फ़ोल्डर में `npm run finish-setup` चलाएँ।

बिना सवालों के इंस्टॉल करने के लिए, जैसे cloud-init से, जवाब एनवायरनमेंट वेरिएबल के रूप में दें। इंस्टॉलर की शुरुआत की टिप्पणियाँ उन सभी की सूची देती हैं। यह कमांड Let's Encrypt के साथ HTTPS, एडमिन खाता और ईमेल सेट करती है और साइन-अप बंद करती है:

```bash
curl -fsSL https://oneuptime.com/install.sh | \
  ONEUPTIME_HOST=oneuptime.example.com \
  ONEUPTIME_HTTPS_MODE=letsencrypt \
  ONEUPTIME_FIRST_ADMIN_EMAIL=admin@example.com \
  ONEUPTIME_FIRST_ADMIN_PASSWORD='a passphrase of 15 characters or more' \
  ONEUPTIME_SMTP_HOST=smtp.example.com \
  ONEUPTIME_SMTP_USERNAME=alerts@example.com \
  ONEUPTIME_SMTP_PASSWORD='your mail password' \
  ONEUPTIME_DISABLE_SIGNUP=true \
  bash
```

On a server with systemd, the installer also has Docker start at every boot (`systemctl enable docker`), so OneUptime comes back after a reboot.

प्रोडक्शन में OneUptime इसी तरह चलाएँ: इंस्टॉलर नीचे दिया गया [पूर्ण रिपॉज़िटरी इंस्टॉल](#पूर्ण-रिपॉज़िटरी-इंस्टॉल) सेट करता है, जिसे `npm run update`, `npm run backup`, `npm run restore` और `npm run doctor` चलता रखते हैं। [स्टैंडअलोन त्वरित शुरुआत](#स्टैंडअलोन-त्वरित-शुरुआत-न-क्लोन-न-nodejs) OneUptime को आज़माने के लिए है।

### स्टैंडअलोन त्वरित शुरुआत (न क्लोन, न Node.js)

त्वरित शुरुआत OneUptime को एक ही फ़ाइल से चलाती है, उसे आज़माने के लिए: जिस सर्वर पर आप निर्भर हैं, उसके लिए ऊपर दिया गया इंस्टॉलर इस्तेमाल करें। त्वरित शुरुआत में पूर्ण इंस्टॉल का कोई भी टूल नहीं है:

- `npm run update`, जो नई सेटिंग्स जोड़ता है, बदले गए डिफ़ॉल्ट लागू करता है और किसी अपडेट के मेजर वर्ज़न छोड़ने से पहले रुक जाता है: इसके बजाय [त्वरित शुरुआत अपडेट करें](#त्वरित-शुरुआत-अपडेट-करें) फ़ाइल को फिर से डाउनलोड करता है।
- `npm run backup` और `npm run restore`, और Admin Dashboard में सर्वर सेटअप उनके बैकअप के बारे में जो दिखाता है: इसके बजाय [त्वरित शुरुआत का बैकअप लें](#त्वरित-शुरुआत-का-बैकअप-लें) यह काम हाथ से करता है।
- `npm run doctor`, और वे जाँचें जो `npm start` OneUptime शुरू करने से पहले और बाद में करता है।
- सर्वर के हिसाब से तय की गई मेमोरी सीमाएँ: 16 GB से कम मेमोरी होने पर, फ़ाइल के हेडर में दिखाए अनुसार इन्हें `.env` में ख़ुद सेट करें।
- low-RAM और scale ओवरले, साथ आने वाला ClamAV, और Valkey की append-only फ़ाइल (`VALKEY_APPEND_ONLY`)।

यदि आपके पास पहले से Compose v2 प्लगइन के साथ Docker है और आप रिपॉज़िटरी क्लोन किए बिना या होस्ट पर Node.js इंस्टॉल किए बिना OneUptime शुरू करना चाहते हैं, तो स्टैंडअलोन `compose.quickstart.yml` फ़ाइल को, उसके साथ प्रोब की seccomp प्रोफ़ाइल रखकर, डाउनलोड करें और उसी फ़ोल्डर में चलाएँ:

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml up -d
```

पहली बार शुरू होने पर, `init-secrets` स्थायी Docker वॉल्यूम में रैंडम 256-बिट सीक्रेट बनाता है ताकि रीस्टार्ट उन्हें अपने-आप दोबारा इस्तेमाल करें, और ClickHouse कॉन्फ़िगरेशन सीधे Compose फ़ाइल के भीतर जुड़ा है। प्रोब आपके सिंथेटिक मॉनिटर के ब्राउज़र को पूर्ण इंस्टॉल की तरह ही सीमित करके चलाता है, जिसकी seccomp प्रोफ़ाइल `compose.quickstart.seccomp.json` में है: इसे उसी फ़ोल्डर में रखें, वरना शुरुआत कुछ भी बदलने से पहले रुक जाती है।

कस्टम `HOST`, HTTPS, पोर्ट, ईमेल या अपने सीक्रेट सेट करने के लिए `compose.quickstart.yml` के साथ एक मानक `.env` फ़ाइल रखें और `docker compose -f compose.quickstart.yml up -d` फिर से चलाएँ। [`config.example.env`](https://github.com/OneUptime/oneuptime/blob/release/config.example.env) में ऐप, इनग्रेस, प्रोब और रनर के लिए जो भी सेटिंग है, वह वहाँ काम करती है, और उसका डिफ़ॉल्ट वही है जो पूर्ण इंस्टॉल में है। जिस मान में `$` या `#` हो, उसे सिंगल कोट्स में रखें, जैसे `GLOBAL_EMAIL_SMTP_PASSWORD='p@ss$word #1'`: इनके बिना Compose `$` को किसी वेरिएबल की शुरुआत और `#` को किसी टिप्पणी की शुरुआत मानता है।

Then create the admin account with the sign-up link the app writes to its log once it is up: only that link, which holds the server's setup token, can create the first account. This finds it:

```bash
docker compose -f compose.quickstart.yml logs app | grep "Create the admin account at"
```

### पूर्ण रिपॉज़िटरी इंस्टॉल

:::steps
### release ब्रांच क्लोन करें

`release` ब्रांच में नवीनतम रिलीज़ की फ़ाइलें हैं।

```bash
git clone --depth 1 --single-branch --branch release https://github.com/OneUptime/oneuptime.git
cd oneuptime
```

### config.env बनाएँ

OneUptime की सारी सेटिंग्स `config.env` में हैं। उदाहरण से शुरू करें:

```bash
cp config.example.env config.env
```

### होस्टनेम सेट करें

`config.env` खोलें और `HOST` को उस डोमेन नाम या IP पते पर सेट करें जिससे लोग OneUptime तक पहुँचेंगे, `http://` के बिना। `localhost` सिर्फ़ तब रखें जब आप OneUptime को अपने कंप्यूटर पर आज़मा रहे हों। IPv6 पता वेब पते की तरह ब्रैकेट में लिखा जाता है, और पोर्ट हो तो उनके बाद: `HOST=[2001:db8::1]:8080`।

```ini title="config.env"
HOST=oneuptime.example.com
```

### OneUptime शुरू करें

:::tabs
@tab npm
```bash
npm start
```
@tab Docker CLI
```bash
sh Scripts/Install/WithConfig.sh docker compose up --remove-orphans -d
```
पहली बार शुरू करने से पहले प्लेसहोल्डर सीक्रेट ख़ुद बदलें, जैसा [रैंडम सीक्रेट बनाएँ](#रैंडम-सीक्रेट-बनाएँ) में दिखाया गया है: यह काम सिर्फ़ `npm start` आपके लिए करता है।
:::

`npm start` पहले सर्वर जाँचता है: Docker, मेमोरी, डिस्क की जगह, OneUptime जिन पोर्ट का इस्तेमाल करता है, और `HOST`। जो कुछ भी OneUptime को काम करने से रोकेगा, उस पर यह रुक जाता है और बताता है कि क्या बदलना है। फिर यह `config.env` के हर प्लेसहोल्डर सीक्रेट को उसका अपना रैंडम मान देता है, OneUptime शुरू करता है और हर हिस्से के जवाब देने तक रुकता है। पहली शुरुआत में कई मिनट लगते हैं, जब Docker इमेज डाउनलोड करता है और OneUptime अपने डेटाबेस बनाता है। यह **OneUptime is up!** और खोलने के पते के साथ ख़त्म होता है।

### पहला खाता बनाएँ

Open the sign-up link `npm start` prints after **OneUptime is up!**, such as `http://localhost/accounts/register?setup=...`, and sign up. नए इंस्टेंस का पहला खाता उसका मास्टर एडमिन बनता है, जो `/admin` पर Admin Dashboard खोल सकता है। Only a link that holds the server's setup token, `ONEUPTIME_SETUP_TOKEN` in `config.env`, can create that account: a sign-up without it is refused, so nobody who finds your server first can make themselves its admin. `npm run status-check` prints the link again. Once the server has an account, the token is not used.

To create the account without a browser, set `ONEUPTIME_FIRST_ADMIN_EMAIL` and `ONEUPTIME_FIRST_ADMIN_PASSWORD` (15 to 100 characters) in `config.env` before the first start: OneUptime creates the account as it starts, and you can then delete the password from `config.env`. The installer at `https://oneuptime.com/install.sh` asks for them.

जो कोई भी पेज तक पहुँच सकता है, वह आपके बाद साइन अप कर सकता है। इसे रोकने के लिए Admin Dashboard खोलें, **सेटिंग्स > प्रमाणीकरण** पर जाएँ और **साइन अप करने दें** बंद करें। जिन लोगों को आप किसी प्रोजेक्ट में बुलाते हैं, वे फिर भी अपना खाता बना सकते हैं। To have sign-up off from the first start, set `DISABLE_SIGNUP=true` in `config.env` before it: OneUptime reads it once, while the server is new, and the switch decides from then on.

फिर `/admin/setup` पर सर्वर का सेटअप पूरा करें, जहाँ ईमेल, SMS और कॉल सेट अप और टेस्ट होते हैं: देखें [सर्वर का सेटअप पूरा करें](/docs/installation/self-hosting-guide#सर्वर-का-सेटअप-पूरा-करें)।
:::

### रैंडम सीक्रेट बनाएँ

`config.example.env` हर सीक्रेट को एक प्लेसहोल्डर के रूप में देती है जो GitHub पर सार्वजनिक है। `npm start` कुछ भी शुरू करने से पहले हर एक को उसका अपना रैंडम मान देता है, और उन सेटिंग्स के नाम बताता है जो उसने भरीं:

| सेटिंग | यह किसकी सुरक्षा करती है |
| --- | --- |
| `ONEUPTIME_SECRET` | OneUptime की अपनी सेवाओं के बीच के कॉल। |
| `ENCRYPTION_SECRET` | OneUptime के रखे सीक्रेट, जैसे इंटीग्रेशन टोकन और SMTP पासवर्ड, और उसके जारी किए साइन-इन टोकन। |
| `DATABASE_PASSWORD`, `CLICKHOUSE_PASSWORD`, `VALKEY_PASSWORD` | तीनों डेटा स्टोर। |
| `REGISTER_PROBE_KEY` | आपके इंस्टेंस में प्रोब रजिस्टर करना। |
| `GLOBAL_PROBE_1_KEY`, `GLOBAL_PROBE_2_KEY` | वे ग्लोबल प्रोब जिन्हें Docker Compose चला सकता है (`probe-1` डिफ़ॉल्ट रूप से चलता है)। |
| `GLOBAL_RUNNER_KEY` | साथ आने वाला ग्लोबल Runner, जो हर प्रोजेक्ट के JavaScript चरण और AI कोड फ़िक्स चलाता है। |
| `ONEUPTIME_SETUP_TOKEN` | Creating a new server's first account, its admin: only a sign-up link that holds it can. Not used once the server has an account. |

> [!IMPORTANT]
> Keep the secrets once OneUptime has started. PostgreSQL takes its password only when it creates its database, and changing `ENCRYPTION_SECRET` alone later makes every value encrypted with the old one unreadable: rotate it with `npm run rotate-encryption-secret` instead, which encrypts every stored value again with the new key. That is why `npm start` sets `DATABASE_PASSWORD` and `ENCRYPTION_SECRET` only on a new install, before PostgreSQL creates its database.

Docker CLI के साथ, पहली बार शुरू करने से पहले प्लेसहोल्डर ख़ुद बदलें:

```bash
while grep -q "please-change-this-to-random-value" config.env; do
  sed -i "0,/please-change-this-to-random-value/{s/please-change-this-to-random-value/$(openssl rand -hex 32)/}" config.env
done
grep -c "please-change-this" config.env
```

आख़िरी कमांड `0` दिखाती है: कोई प्लेसहोल्डर नहीं बचा। लूप GNU `sed` इस्तेमाल करता है, जो हर Linux सर्वर पर होता है।

## HTTPS सेट अप करें

जब तक आप HTTPS जोड़ने के दो तरीक़ों में से एक नहीं चुनते, OneUptime सादा HTTP देता है:

| | OneUptime को सर्टिफ़िकेट लेने दें | अपनी ख़ुद की रिवर्स प्रॉक्सी इस्तेमाल करें |
| --- | --- | --- |
| **TLS कहाँ ख़त्म होता है** | OneUptime के `ingress` पर, एक मुफ़्त Let's Encrypt सर्टिफ़िकेट के साथ जिसे वह ख़ुद रिन्यू करता है | आपकी प्रॉक्सी पर: Caddy, Nginx या कोई लोड बैलेंसर |
| **आपको क्या चाहिए** | सर्वर की ओर इशारा करने वाला एक सार्वजनिक डोमेन नाम, और इंटरनेट से पहुँचने योग्य पोर्ट 80 और 443 | एक प्रॉक्सी, और आपके डोमेन का सर्टिफ़िकेट |
| **सेटिंग्स** | `PROVISION_SSL=true`, `HTTP_PROTOCOL=https` | `PROVISION_SSL=false`, `HTTP_PROTOCOL=https`, `TRUSTED_PROXY_HOPS=2` |
| **कस्टम डोमेन पर स्थिति पृष्ठ** | बिना अतिरिक्त सेटअप के काम करते हैं | आपकी प्रॉक्सी को वे डोमेन भी देने होंगे |

अगर आप स्थिति पृष्ठ या डैशबोर्ड कस्टम डोमेन पर रखते हैं, तो TLS OneUptime को संभालने देना ज़्यादा आसान है: ingress उन डोमेन के सर्टिफ़िकेट ख़ुद ऑर्डर करता है और देता है।

`HTTP_PROTOCOL=https` के साथ OneUptime HTTPS लिंक बनाता है, साइन-इन कुकी को HTTPS पर रखता है और ब्राउज़र से कहता है कि वे आपके `HOST` तक सिर्फ़ HTTPS से पहुँचें। ब्राउज़र एक साल तक, उस नाम के हर पोर्ट पर, इसी का पालन करता है, इसलिए अगर कभी `HOST` को फिर से सादे HTTP पर जवाब देना हो, तो कुछ समय पहले `HSTS_MAX_AGE_SECONDS=0` को `config.env` में सेट करें: ब्राउज़र अपनी अगली विज़िट पर यह नियम भूल जाते हैं।

### OneUptime को सर्टिफ़िकेट लेने दें

:::steps
#### अपने डोमेन को सर्वर की ओर करें

अपने डोमेन के लिए एक DNS `A` रिकॉर्ड (IPv6 के लिए `AAAA`) बनाएँ, जिसका मान सर्वर का सार्वजनिक IP पता हो। `AAAA` रिकॉर्ड के साथ OneUptime के लिए IPv6 भी चालू करें: [विज़िटर के पते](#विज़िटर-के-पते) देखें।

#### सर्टिफ़िकेट प्रोविज़निंग चालू करें

`config.env` में ये मान सेट करें:

```ini title="config.env"
HOST=oneuptime.example.com
PROVISION_SSL=true
HTTP_PROTOCOL=https
LETS_ENCRYPT_NOTIFICATION_EMAIL=ops@yourdomain.com
```

`HOST` एक डोमेन नाम होना चाहिए: OneUptime किसी IP पते या `localhost` के लिए सर्टिफ़िकेट नहीं ले सकता। खाली छोड़ने पर `npm start` अपने-आप `LETS_ENCRYPT_ACCOUNT_KEY` बना देता है, और `LETS_ENCRYPT_NOTIFICATION_EMAIL` को Let's Encrypt से नवीनीकरण सूचनाएँ मिलती हैं।

#### नई सेटिंग्स के साथ फिर से शुरू करें

```bash
npm start
```

#### अपना इंस्टेंस HTTPS पर खोलें

`https://oneuptime.example.com` खोलें। OneUptime शुरू होते समय सर्टिफ़िकेट ऑर्डर करता है और फिर हर घंटे उसे जाँचता है, और 30 दिन से कम बचने पर उसे रिन्यू करता है। पहला सर्टिफ़िकेट आने तक, आम तौर पर कुछ ही मिनटों में, ingress एक अस्थायी सेल्फ़-साइन्ड सर्टिफ़िकेट देता है और आपका ब्राउज़र चेतावनी दिखाता है।
:::

### Order certificates from another ACME server, or over DNS

OneUptime orders `HOST`'s certificate and the custom domains' from Let's Encrypt, which checks each name by connecting to it on port 80 from the internet. Settings in `config.env` change that:

- **Another ACME server.** `ACME_DIRECTORY_URL` orders them from a certificate authority of your own that speaks ACME, such as step-ca, HashiCorp Vault or Active Directory Certificate Services, which a server without internet access can reach; or from a public one that asks for an external account binding, such as ZeroSSL or Sectigo.
- **`HOST`'s name over DNS (DNS-01).** `ACME_DNS_PROVIDER` proves `HOST`'s name with the TXT record `_acme-challenge.<HOST>`, which OneUptime adds through your DNS provider's API before the check and removes after it, so port 80 can stay closed to the internet. It works with Cloudflare and Amazon Route 53. Custom domains are their owners' names, in zones OneUptime cannot write to: they are still checked on port 80.

Set them besides the settings of [Let OneUptime get a certificate](#let-oneuptime-get-a-certificate), and restart with `npm start`. A `config.env` from before these settings does not have their lines: `npm run update` adds them.

#### Your own ACME server

With step-ca, for example, on a network the internet does not reach:

```ini title="config.env"
HOST=oneuptime.example.internal
PROVISION_SSL=true
HTTP_PROTOCOL=https
ACME_DIRECTORY_URL=https://ca.example.internal/acme/acme/directory
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

OneUptime connects to the ACME server over HTTPS, so it has to trust the server's certificate: put your certificate authority's root in the file `TRUSTED_CA_CERTIFICATES_FILE` names (see [Trust your own certificate authority](#trust-your-own-certificate-authority)). Without it, the order fails and says so. The ACME server then checks `HOST`'s name on port 80 of the server, or over DNS with `ACME_DNS_PROVIDER`. Browsers trust the certificate when the devices they run on trust your certificate authority, and `npm run doctor` checks it against that file too.

For an ACME server that asks for an external account binding, set the key ID and the HMAC key it shows you, here ZeroSSL's:

```ini title="config.env"
ACME_DIRECTORY_URL=https://acme.zerossl.com/v2/DV90
ACME_EAB_KID=your-eab-key-id
ACME_EAB_HMAC_KEY=your-eab-hmac-key
```

OneUptime spaces its orders to stay within Let's Encrypt's rate limits only when it orders from Let's Encrypt. A certificate that lives less than 90 days, as step-ca's do (24 hours unless you change it), is renewed, and warned about by **OneUptime Health** and `npm run doctor`, in the same share of its life as a 90-day one: `HOST`'s is renewed in its last third, 8 hours before a 24-hour certificate expires.

#### Prove HOST's name over DNS

With Cloudflare, create an API token in **My Profile > API Tokens** with the **Zone > Zone > Read** and **Zone > DNS > Edit** permissions for the zone that holds `HOST`:

```ini title="config.env"
ACME_DNS_PROVIDER=cloudflare
ACME_DNS_CLOUDFLARE_API_TOKEN=your-api-token
```

With Amazon Route 53, give the access key of an IAM user:

```ini title="config.env"
ACME_DNS_PROVIDER=route53
ACME_DNS_ROUTE53_ACCESS_KEY_ID=your-access-key-id
ACME_DNS_ROUTE53_SECRET_ACCESS_KEY=your-secret-access-key
# Optional: found by HOST's name when empty.
ACME_DNS_ROUTE53_HOSTED_ZONE_ID=Z0123456789ABCDEFGHIJ
```

On an EC2 instance, leave the access key empty to use the role of the instance's profile instead, and set the instance's metadata hop limit to 2, so that containers reach it. The IAM user or role needs these permissions:

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Action": "route53:ChangeResourceRecordSets",
      "Resource": "arn:aws:route53:::hostedzone/Z0123456789ABCDEFGHIJ"
    },
    {
      "Effect": "Allow",
      "Action": ["route53:GetChange", "route53:ListHostedZonesByName"],
      "Resource": "*"
    }
  ]
}
```

OneUptime waits until Route 53 serves the record on all of its name servers before the ACME server checks it. When an order fails, **OneUptime Health** in the Admin Dashboard says why, as the DNS provider answered: a token or key it does not take, a missing permission, or no zone that holds `HOST`. A record OneUptime cannot remove after an order does no harm: the log names it, and you can remove it by hand.

### Use your own certificate

OneUptime's ingress serves `HOST` over HTTPS with a certificate you already have: one your own certificate authority issued, a wildcard certificate, or one you bought. No proxy goes in front, and nothing is ordered from Let's Encrypt.

:::steps
#### Put the certificate in the certs folder

Copy the certificate, followed by its chain, and its private key into the `certs` folder of the OneUptime folder, and keep the key to its owner:

```bash
cp /path/to/fullchain.pem certs/oneuptime.crt
cp /path/to/privkey.pem certs/oneuptime.key
chmod 600 certs/oneuptime.key
```

Both files are in PEM form. The certificate file starts with `-----BEGIN CERTIFICATE-----`: your domain's certificate first, then the certificates of the authorities that issued it, as `fullchain.pem` holds them. The key file starts with `-----BEGIN PRIVATE KEY-----`, or a line like it, and has no passphrase, which the ingress cannot type: `openssl pkey -in key.pem -out key-without-passphrase.pem` writes it without one. A `.pfx` or `.p12` file gives both with `openssl pkcs12 -in cert.pfx -nokeys -out oneuptime.crt` and `openssl pkcs12 -in cert.pfx -nocerts -nodes -out oneuptime.key`. Git leaves your files in the `certs` folder alone.

#### Name the files in config.env

```ini title="config.env"
HOST=oneuptime.example.com
HTTP_PROTOCOL=https
PROVISION_SSL=false
SSL_CERTIFICATE_FILE=./certs/oneuptime.crt
SSL_CERTIFICATE_KEY_FILE=./certs/oneuptime.key
```

The certificate has to cover `HOST`: its name, or a wildcard such as `*.example.com`. Both paths start with `./certs/`: Docker Compose mounts that folder, read-only, in the ingress, and no other folder of this server. A `config.env` from before these settings does not have the lines: `npm run update` adds them.

#### Restart with the new settings

```bash
npm start
```

`npm start` checks the files first, as the ingress does. It stops when a file is missing, when the key is not the certificate's, when the certificate does not cover `HOST`, has expired or comes after its chain, and when `PROVISION_SSL=true` would order another certificate for `HOST` besides. It says what to change, and which certificate `HOST` is served with when nothing is wrong. `npm run doctor` says the same.

#### Open your instance over HTTPS

Open `https://oneuptime.example.com`. Your browser shows your certificate.
:::

To renew the certificate, copy the new files over the old ones, under the same names. The ingress reads them again every minute and serves the new certificate within a minute or two, with no restart. It serves only a pair that passes its checks: a renewed certificate with the old key, for example, is not served. The ingress then keeps the certificate it has and says why in its log, `docker compose logs ingress`.

**OneUptime Health** in the Admin Dashboard warns 14 days before the certificate `HOST` is served with expires, and emails the server admins. It also says when the ingress serves its temporary certificate instead, which happens when it has never been able to serve yours, and where to look.

The [standalone quickstart](#standalone-quickstart-no-clone-no-nodejs) mounts no `certs` folder: to use your own certificate, run OneUptime with the installer.

### अपनी ख़ुद की रिवर्स प्रॉक्सी इस्तेमाल करें

ये चरण प्रॉक्सी को उसी सर्वर पर चलाते हैं जिस पर OneUptime है। अगर आपकी प्रॉक्सी किसी दूसरी मशीन पर चलती है, तो पहला चरण छोड़ दें, प्रॉक्सी को इस सर्वर के पोर्ट 80 की ओर करें, और अपने क्लाउड प्रदाता के फ़ायरवॉल से पोर्ट 80 और 443 तक सिर्फ़ प्रॉक्सी को पहुँचने दें: जो विज़िटर प्रॉक्सी को छोड़कर OneUptime तक पहुँचता है, वह वह पता चुन सकता है जिससे OneUptime उसे गिनता है।

:::steps
#### ingress को पोर्ट 80 और 443 से हटाएँ

प्रॉक्सी को पोर्ट 80 और 443 चाहिए, इसलिए ingress को दूसरे पोर्ट पर ले जाएँ और उन्हें सिर्फ़ इस सर्वर के लूपबैक पते `127.0.0.1` पर प्रकाशित करें, ताकि विज़िटर सिर्फ़ आपकी प्रॉक्सी से होकर OneUptime तक पहुँचें:

```ini title="config.env"
ONEUPTIME_HTTP_PORT=127.0.0.1:8080
STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443
```

प्रोब होस्ट का नेटवर्क इस्तेमाल करता है और `http://localhost` के ज़रिए OneUptime तक पहुँचता है। `npm start` उसे ingress के नए पोर्ट, `http://localhost:8080`, पर ले जाता है और यह बताता है।

#### OneUptime को बताएँ कि वह प्रॉक्सी के पीछे है

```ini title="config.env"
HOST=oneuptime.example.com
HTTP_PROTOCOL=https
PROVISION_SSL=false
TRUSTED_PROXY_HOPS=2
```

`HTTP_PROTOCOL=https` से OneUptime के बनाए लिंक HTTPS इस्तेमाल करते हैं। `TRUSTED_PROXY_HOPS=2` आपकी प्रॉक्सी और OneUptime के ingress को गिनता है, ताकि OneUptime IP अनुमति-सूची और रेट लिमिट के लिए विज़िटर का असली पता पढ़े। `X-Forwarded-For` में जोड़ने वाली हर अगली प्रॉक्सी, जैसे CDN या लोड बैलेंसर, के लिए एक और जोड़ें।

#### नए पोर्ट पर OneUptime फिर से शुरू करें

```bash
npm start
```

`npm start` OneUptime को वहीं जाँचता है जहाँ ingress अब सुनता है, `127.0.0.1:8080`, और **OneUptime is up!** के साथ ख़त्म होता है।

अब सिर्फ़ यही सर्वर ingress तक पहुँचता है। ingress अनुरोधों को होस्टनेम के हिसाब से भेजता है: पूरा ऐप्लिकेशन सिर्फ़ `HOST` और `localhost` से मिलता है, और कोई भी दूसरा नाम, पता `127.0.0.1` भी, स्थिति पृष्ठ का डोमेन माना जाता है। इसलिए आपकी प्रॉक्सी `HOST` आगे भेजती है, यानी वह नाम जो ब्राउज़र ने माँगा था, प्रोब `http://localhost:8080` को कॉल करता है, और `npm start` के आख़िर वाली जाँच, `npm run doctor` की तरह, होस्टनेम `localhost:8080` के साथ `127.0.0.1:8080` से जुड़ती है।

#### प्रॉक्सी कॉन्फ़िगर करें

:::tabs
@tab Caddy
```text title="Caddyfile"
oneuptime.example.com {
	reverse_proxy localhost:8080
}
```
Caddy सर्टिफ़िकेट ख़ुद लेता और रिन्यू करता है, HTTP को HTTPS पर रीडायरेक्ट करता है और WebSocket कनेक्शन आगे जाने देता है। फ़ाइल बदलने के बाद Caddy को रीलोड करें, उदाहरण के लिए `sudo systemctl reload caddy` से।

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Caddy and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Nginx
```nginx title="/etc/nginx/conf.d/oneuptime.conf"
map $http_upgrade $oneuptime_connection_upgrade {
    default upgrade;
    ""      close;
}

server {
    listen 80;
    server_name oneuptime.example.com;
    return 301 https://$host$request_uri;
}

server {
    listen 443 ssl;
    server_name oneuptime.example.com;

    ssl_certificate     /etc/letsencrypt/live/oneuptime.example.com/fullchain.pem;
    ssl_certificate_key /etc/letsencrypt/live/oneuptime.example.com/privkey.pem;

    # The limits OneUptime's own ingress uses.
    client_max_body_size 50M;
    proxy_read_timeout 300s;
    proxy_send_timeout 300s;

    proxy_http_version 1.1;
    proxy_set_header Host $host;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    proxy_set_header X-Forwarded-Proto $scheme;
    proxy_set_header Upgrade $http_upgrade;
    proxy_set_header Connection $oneuptime_connection_upgrade;

    location / {
        proxy_pass http://127.0.0.1:8080;
    }

    # MCP clients keep a stream open.
    location /mcp {
        proxy_pass http://127.0.0.1:8080;
        proxy_buffering off;
        proxy_read_timeout 120s;
        proxy_send_timeout 120s;
    }
}
```
सर्टिफ़िकेट के पाथ वे जगहें हैं जहाँ Certbot Let's Encrypt सर्टिफ़िकेट रखता है; अगर आपका सर्टिफ़िकेट कहीं और से आया है, तो उसके पाथ इस्तेमाल करें। `sudo nginx -t && sudo systemctl reload nginx` से फ़ाइल जाँचें और Nginx रीलोड करें।

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Nginx and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Traefik
Run Traefik on this server as a service, or in a container with `network_mode: host`, so it reaches `127.0.0.1:8080`. Its static configuration names the entry points, a certificate resolver and a longer read timeout, and a file of dynamic configuration sends `HOST` to OneUptime:

```yaml title="/etc/traefik/traefik.yml"
entryPoints:
  web:
    address: ":80"
    http:
      redirections:
        entryPoint:
          to: websecure
          scheme: https
  websecure:
    address: ":443"
    transport:
      respondingTimeouts:
        readTimeout: 300s

certificatesResolvers:
  letsencrypt:
    acme:
      email: ops@example.com
      storage: /etc/traefik/acme.json
      httpChallenge:
        entryPoint: web

providers:
  file:
    directory: /etc/traefik/dynamic
```

```yaml title="/etc/traefik/dynamic/oneuptime.yml"
http:
  routers:
    oneuptime:
      rule: Host(`oneuptime.example.com`)
      entryPoints:
        - websecure
      service: oneuptime
      tls:
        certResolver: letsencrypt
  services:
    oneuptime:
      loadBalancer:
        servers:
          - url: http://127.0.0.1:8080
```
Traefik gets and renews the certificate itself, passes on the host name, sets `X-Forwarded-Proto` and `X-Forwarded-For` in place of any a visitor sends, and passes WebSocket connections and MCP streams through. From Traefik 3 on, it ends a request it has not read within 60 seconds, such as a long upload: `readTimeout` gives it the 300 seconds of OneUptime's own ingress. It limits no request body, and OneUptime's ingress refuses one over 50 MB. Restart Traefik after you change its static configuration; it reads the dynamic file again by itself.

With Cloudflare's proxy in front of Traefik too, list Cloudflare's addresses under the entry point's `forwardedHeaders.trustedIPs`, so that Traefik keeps the visitor's address Cloudflare sends, and set `TRUSTED_PROXY_HOPS=3`: Cloudflare, Traefik and the ingress.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Traefik and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab HAProxy
HAProxy reads the certificate, followed by its chain, and its key from one file: `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`. Keep the `global` section of `/etc/haproxy/haproxy.cfg`, and put these sections after it, in place of the rest:

```text title="/etc/haproxy/haproxy.cfg"
defaults
    mode http
    option forwardfor
    timeout connect 5s
    timeout client  300s
    timeout server  300s
    # WebSocket connections stay open this long while quiet.
    timeout tunnel  1h

frontend oneuptime_http
    bind :80
    http-request redirect scheme https code 301

frontend oneuptime_https
    bind :443 ssl crt /etc/haproxy/certs/oneuptime.example.com.pem
    http-request set-header X-Forwarded-Proto https
    default_backend oneuptime

backend oneuptime
    server ingress 127.0.0.1:8080
```
HAProxy passes on the host name as the browser sent it, `option forwardfor` adds the visitor's address to `X-Forwarded-For`, and `timeout tunnel` keeps WebSocket connections open while they are quiet. It limits no request body, and OneUptime's ingress refuses one over 50 MB. Check the file and reload HAProxy with `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy`.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts HAProxy and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Apache
On Debian and Ubuntu, turn on the modules the site needs:

```bash
sudo a2enmod ssl proxy proxy_http proxy_wstunnel headers rewrite
```

```apache title="/etc/apache2/sites-available/oneuptime.conf"
<VirtualHost *:80>
    ServerName oneuptime.example.com
    Redirect permanent / https://oneuptime.example.com/
</VirtualHost>

<VirtualHost *:443>
    ServerName oneuptime.example.com

    SSLEngine on
    SSLCertificateFile    /etc/letsencrypt/live/oneuptime.example.com/fullchain.pem
    SSLCertificateKeyFile /etc/letsencrypt/live/oneuptime.example.com/privkey.pem

    # The host name the browser sent, the scheme, and the limits OneUptime's own ingress uses.
    ProxyPreserveHost On
    RequestHeader set X-Forwarded-Proto "https"
    ProxyTimeout 300
    LimitRequestBody 52428800

    # WebSocket connections.
    RewriteEngine On
    RewriteCond %{HTTP:Upgrade} =websocket [NC]
    RewriteRule ^/(.*)$ ws://127.0.0.1:8080/$1 [P,L]

    # MCP clients keep a stream open.
    ProxyPass        /mcp http://127.0.0.1:8080/mcp flushpackets=on
    ProxyPassReverse /mcp http://127.0.0.1:8080/mcp

    ProxyPass        / http://127.0.0.1:8080/
    ProxyPassReverse / http://127.0.0.1:8080/
</VirtualHost>
```
Apache adds the visitor's address to `X-Forwarded-For` itself. The certificate paths are where Certbot puts a Let's Encrypt certificate; use your own certificate's paths if it comes from elsewhere. Turn the site on and reload Apache with `sudo a2ensite oneuptime && sudo apachectl configtest && sudo systemctl reload apache2`.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Apache and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Cloudflare Tunnel
Cloudflare ends TLS at its edge, and `cloudflared` on this server brings each request to the ingress, so no port of this server has to be open to the internet. Create the tunnel with `cloudflared tunnel create oneuptime`, which writes its credentials file, and point `HOST` at it with `cloudflared tunnel route dns oneuptime oneuptime.example.com`. Then move the credentials file to `/etc/cloudflared`, and send `HOST` to the ingress:

```yaml title="/etc/cloudflared/config.yml"
tunnel: <tunnel ID>
credentials-file: /etc/cloudflared/<tunnel ID>.json

ingress:
  - hostname: oneuptime.example.com
    service: http://localhost:8080
  - service: http_status:404
```
Run `cloudflared` on this server as a service, or in a container with `network_mode: host`, so it reaches `localhost:8080`, and restart it after you change the file. In a tunnel you manage from Cloudflare's dashboard instead, route `HOST` to the service `http://localhost:8080` there.

Cloudflare passes on the host name, sends `X-Forwarded-Proto`, adds the visitor's address to `X-Forwarded-For`, and passes WebSocket connections through. It ends a request with error 524 when OneUptime takes more than 100 seconds to answer it, where OneUptime's own ingress waits 300 seconds. It takes request bodies of up to 100 MB on its Free and Pro plans, more than the 50 MB OneUptime's ingress takes.

Cloudflare passes on only the names it serves: status pages, dashboards and forms on their own domains reach the tunnel only as zones of your Cloudflare account, each routed to the tunnel with a rule of its own above the last one, or as custom hostnames of Cloudflare for SaaS.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Cloudflare and the ingress, as `cloudflared` adds no address to `X-Forwarded-For`. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab AWS ALB
An Application Load Balancer ends TLS with a certificate from AWS Certificate Manager, and forwards each request to port 80 of this server. As with any proxy on another machine, skip the first step above: the ingress stays on ports 80 and 443, and only the load balancer's security group may reach them. Set up the load balancer with:

- A target group with the protocol `HTTP` and the port `80`, this server as its target, and health checks on the path `/status/live`, which OneUptime answers whatever the host name.
- A listener for `HTTPS` on port 443, with your certificate, that forwards to the target group, and one for `HTTP` on port 80 that redirects to HTTPS.
- An idle timeout of 300 seconds in the load balancer's attributes, in place of 60, as long as OneUptime's own ingress waits for its slowest answers.

The load balancer passes on the host name, sends `X-Forwarded-Proto`, adds the visitor's address to `X-Forwarded-For`, and passes WebSocket connections through. It limits no request body, and OneUptime's ingress refuses one over 50 MB.

`config.env` keeps the settings of the step that tells OneUptime it is behind a proxy: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts the load balancer and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
:::

Each of them sends `X-Forwarded-Proto`, which tells OneUptime that a visitor came over HTTPS. Any other proxy has to send it too, or the sign-in cookies of status pages and dashboards on your custom domains are not kept on HTTPS.

#### प्रॉक्सी के ज़रिए अपना इंस्टेंस खोलें

`https://oneuptime.example.com` खोलें। आपको OneUptime का साइन-इन पेज दिखना चाहिए, जो आपकी प्रॉक्सी के सर्टिफ़िकेट के साथ दिया गया हो।
:::

> [!NOTE]
> अपनी ख़ुद की प्रॉक्सी के पीछे टेलीमेट्री OTLP/HTTP (`/otlp`) से भेजें। gRPC पर OTLP, OneUptime तक तभी पहुँचता है जब उसका अपना ingress TLS ख़त्म करता है (`PROVISION_SSL=true`)।

### Custom domains behind your own proxy

Status pages, dashboards and forms on their own domains reach OneUptime through your proxy as well, so the proxy has to serve each of those domains over HTTPS. Two setups do that with no change to the proxy when someone adds a domain, and only for a domain whose CNAME record OneUptime has verified:

| | Caddy orders the certificates | HAProxy passes the domains on to OneUptime |
| --- | --- | --- |
| **Who orders a domain's certificate** | Caddy, the first time someone opens the domain | OneUptime, from Let's Encrypt, once the domain is verified |
| **HOST's certificate** | Caddy's | Your proxy's |
| **Settings** | Those of the steps above | `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt`, `INGRESS_PROXY_PROTOCOL=true`, `TRUSTED_PROXY_HOPS=1` |

Nginx does neither: it orders no certificates, and while it ends TLS for `HOST` it cannot also pass other names on whole and still name each visitor to OneUptime. Behind Nginx, upload a certificate for each domain under its **और फ़ील्ड**, or put Caddy or HAProxy in front of OneUptime instead.

#### Let Caddy order the certificates

Before Caddy orders a certificate for a name it has none for, it asks OneUptime. `GET /status-page-api/custom-domain-allowed?domain=<name>` answers `200` for the domain of a status page, a dashboard or a form whose CNAME record OneUptime has verified, and `404` for any other name, so nobody can make Caddy order certificates for names of their own. Replace the Caddyfile of the steps above with:

```text title="Caddyfile"
{
	on_demand_tls {
		ask http://localhost:8080/status-page-api/custom-domain-allowed
	}
}

oneuptime.example.com {
	reverse_proxy localhost:8080
}

https:// {
	tls {
		on_demand
	}
	reverse_proxy localhost:8080
}
```

Reload Caddy, for example with `sudo systemctl reload caddy`. `config.env` keeps the settings of the steps above, `TRUSTED_PROXY_HOPS=2` included: Caddy replaces any `X-Forwarded-For` a visitor sends with the address it sees.

The first visit to a newly verified domain waits a few seconds while Caddy orders its certificate. A domain verified in the last minute may answer `404` until the minute is over, as OneUptime keeps each answer a minute. Caddy passes each name on as the browser sent it, so OneUptime serves that domain's status page, dashboard or form.

#### Pass the domains on to OneUptime with HAProxy

Here HAProxy ends TLS for `HOST` with its own certificate, and passes every other name on whole to OneUptime's ingress, which orders each domain's certificate from Let's Encrypt and serves it, as it does with no proxy in front. A connection passed on whole has no `X-Forwarded-For` for the proxy to add the visitor to, so HAProxy names each visitor with the PROXY protocol instead, on every connection it opens to the ingress, `HOST`'s included. The ingress then adds the only `X-Forwarded-For` entry OneUptime counts, so `TRUSTED_PROXY_HOPS` goes back to `1`.

The ingress sees HAProxy's connections come from the gateway of OneUptime's Docker network. Print its address:

```bash
docker network ls --quiet --filter name=_oneuptime | xargs docker network inspect --format '{{range .IPAM.Config}}{{.Gateway}} {{end}}'
```

Put it in `config.env`, in place of `172.18.0.1`, next to the settings of the steps above:

```ini title="config.env"
TRUSTED_PROXY_HOPS=1
CUSTOM_DOMAIN_CERTIFICATES=letsencrypt
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=172.18.0.1
```

HAProxy reads `HOST`'s certificate, followed by its chain, and its key from one file: `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`.

```text title="/etc/haproxy/haproxy.cfg"
defaults
    timeout connect 5s
    timeout client  300s
    timeout server  300s
    timeout tunnel  1h

# Port 80: HOST goes to HTTPS. Every other name goes on to OneUptime,
# which answers Let's Encrypt's checks of the custom domains there.
frontend oneuptime_http
    bind :80
    mode http
    http-request redirect scheme https code 301 if { hdr(host) -i oneuptime.example.com }
    default_backend oneuptime_ingress_http

# Port 443: TLS for HOST ends at HAProxy. Every other name passes on whole.
frontend oneuptime_https
    bind :443
    mode tcp
    tcp-request inspect-delay 5s
    tcp-request content accept if { req.ssl_hello_type 1 }
    use_backend oneuptime_host_tls if { req.ssl_sni -i oneuptime.example.com }
    default_backend oneuptime_ingress_tls

backend oneuptime_host_tls
    mode tcp
    server host 127.0.0.1:4443 send-proxy-v2

frontend oneuptime_host
    bind 127.0.0.1:4443 ssl crt /etc/haproxy/certs/oneuptime.example.com.pem accept-proxy
    mode http
    http-request set-header X-Forwarded-Proto https
    default_backend oneuptime_ingress_http

backend oneuptime_ingress_http
    mode http
    server ingress 127.0.0.1:8080 send-proxy-v2

backend oneuptime_ingress_tls
    mode tcp
    server ingress 127.0.0.1:8443 send-proxy-v2
```

Check the file and reload HAProxy with `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy`, then run `npm start`. The ingress now takes only connections that open with the PROXY protocol on ports 8080 and 8443, and `npm start`, `npm run doctor` and the bundled probe reach it on `127.0.0.1:7848` instead (see [Behind a load balancer that sends the PROXY protocol](#behind-a-load-balancer-that-sends-the-proxy-protocol)).

`npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.` A custom domain is served with its own Let's Encrypt certificate within 15 minutes of being verified: its Status column says when.

## Send OTLP over gRPC

The ingress takes OTLP over gRPC without TLS on port 4317 of the server, the OpenTelemetry default, where `ONEUPTIME_OTLP_GRPC_PORT` in `config.env` publishes it. Point an exporter at `oneuptime.example.com:4317` with TLS off, and send your ingestion key in the `x-oneuptime-token` header. In an OpenTelemetry Collector:

```yaml title="otel-collector-config.yaml"
exporters:
  otlp:
    endpoint: oneuptime.example.com:4317
    tls:
      insecure: true
    headers:
      x-oneuptime-token: YOUR_ONEUPTIME_INGESTION_KEY
```

Without TLS, anyone on the network between the exporter and OneUptime can read the ingestion key and the telemetry, so use port 4317 on a network you trust. Over the internet, send gRPC over TLS: to port 443 when OneUptime gets its own certificate (`PROVISION_SSL=true`), or through your own proxy.

### Through your own proxy

Your proxy ends TLS and passes gRPC on to port 4317 as HTTP/2 without TLS. With the proxy on this server, publish the port on the loopback address only, as [Use your own reverse proxy](#use-your-own-reverse-proxy) does:

```ini title="config.env"
ONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:4317
```

Then have the proxy send the OTLP gRPC services there, next to what it sends to OneUptime already:

:::tabs
@tab Caddy
```text title="Caddyfile"
oneuptime.example.com {
	@otlpGrpc path /opentelemetry.proto.collector.*
	reverse_proxy @otlpGrpc h2c://localhost:4317
	reverse_proxy localhost:8080
}
```
@tab Nginx
```nginx title="/etc/nginx/conf.d/oneuptime.conf"
server {
    listen 443 ssl;
    http2 on;
    server_name oneuptime.example.com;

    location /opentelemetry.proto.collector. {
        grpc_pass grpc://127.0.0.1:4317;
        # The limit OneUptime's own ingress uses for gRPC.
        client_max_body_size 4M;
    }

    location / {
        proxy_pass http://127.0.0.1:8080;
    }
}
```
Add the `location` and `http2 on;` to the server you already have, and keep its certificate and `proxy_set_header` lines. Nginx before 1.25.1 takes `listen 443 ssl http2;` instead of `http2 on;`.
@tab Traefik
```yaml title="traefik-dynamic.yaml"
http:
  routers:
    oneuptime-otlp-grpc:
      rule: Host(`oneuptime.example.com`) && PathPrefix(`/opentelemetry.proto.collector.`)
      service: oneuptime-otlp-grpc
      tls: {}
  services:
    oneuptime-otlp-grpc:
      loadBalancer:
        servers:
          - url: h2c://127.0.0.1:4317
```
:::

Exporters then send to `oneuptime.example.com:443` over TLS, without `insecure: true`. With the proxy on another machine, point it at port 4317 of this server rather than `127.0.0.1:4317`, and let only the proxy reach that port.

### Close the port

Leave the setting empty in `config.env`, and run `npm start`:

```ini title="config.env"
ONEUPTIME_OTLP_GRPC_PORT=
```

OTLP over HTTP keeps working on `ONEUPTIME_HTTP_PORT`. A `config.env` from before this setting has no line for it, so the port stays closed until `npm run update` adds the line. `NGINX_HTTP2=off` turns gRPC off on this port too.

`npm run doctor` sends the port a call with no key, as an exporter would, and says whether OneUptime answers it.

## विज़िटर के पते

OneUptime हर विज़िटर को उस पते से गिनता है जिससे वह जुड़ता है: साइन-इन की सीमाएँ, प्रति पते की बाकी सीमाएँ, और स्थिति पृष्ठ व डैशबोर्ड की IP अनुमति-सूची, सभी इसी पते को पढ़ती हैं। दो सेटअप में यह पता विज़िटर का अपना हो, इसके लिए एक सेटिंग चाहिए:

| सेटअप | सेटिंग |
| --- | --- |
| लोग IPv6 से OneUptime तक पहुँचते हैं, उदाहरण के लिए `AAAA` रिकॉर्ड के ज़रिए | OneUptime के नेटवर्क पर IPv6, `docker-compose.override.yml` में |
| OneUptime के सामने आपकी अपनी रिवर्स प्रॉक्सी है | `TRUSTED_PROXY_HOPS=2`, और ingress `127.0.0.1` पर प्रकाशित ([अपनी ख़ुद की रिवर्स प्रॉक्सी इस्तेमाल करें](#अपनी-ख़ुद-की-रिवर्स-प्रॉक्सी-इस्तेमाल-करें) देखें) |

OneUptime के नेटवर्क पर IPv6 के बिना Docker IPv6 से आने वाले हर विज़िटर को अपने एक ही पते से OneUptime तक भेजता है, और OneUptime उन सभी को एक ही विज़िटर गिनता है: एक व्यक्ति के असफल साइन-इन दूसरों को बाहर कर सकते हैं। IPv6 चालू करने के लिए Docker Engine 27 या नया चाहिए (`docker version` आपका संस्करण दिखाता है)।

:::steps
### IPv6 चालू करें

`docker-compose.override.yml` को `docker-compose.yml` के बगल में बनाएँ, या जो फ़ाइल आपके पास है उसमें यह जोड़ें; `npm start` और `npm run update` उसे पढ़ते हैं:

```yaml title="docker-compose.override.yml"
networks:
  oneuptime:
    enable_ipv6: true
```

### OneUptime फिर से शुरू करें

```bash
npm stop
npm start
```

OneUptime रुकता है, और अपने नेटवर्क पर IPv6 के साथ फिर से शुरू होता है। आपका डेटा बना रहता है। जिस नेटवर्क से आपका अपना कोई कंटेनर, जैसे रिवर्स प्रॉक्सी, अभी जुड़ा है, उसे Docker हटा नहीं सकता: उसे पहले OneUptime के नेटवर्क से अलग करें और बाद में फिर से जोड़ें। अगर `npm start` `has active endpoints` के साथ रुक जाए, तो उसे अलग करें और `npm stop` व `npm start` फिर से चलाएँ।

### नेटवर्क जाँचें

```bash
docker network ls --quiet --filter name=_oneuptime | xargs docker network inspect | grep EnableIPv6
```

यह `"EnableIPv6": true,` दिखाता है।
:::

जब कई लोग एक ही निजी नेटवर्क पते से साइन इन करते हैं, तो Admin Dashboard का **OneUptime स्वास्थ्य** पेज यह बताता है, और वह सेटिंग भी जो इसे बदलती है।

### Behind a load balancer that sends the PROXY protocol

A load balancer that ends each connection itself passes every visitor on to OneUptime from its own address, so OneUptime counts all of them as one visitor. Most such load balancers can send the PROXY protocol, which names the visitor at the start of each connection: in DigitalOcean's and Hetzner's load balancer settings it is a switch called **Proxy Protocol**, and on a Linode NodeBalancer the **Proxy Protocol** of each port's configuration.

Turn it on at the load balancer and in `config.env` at the same time. With it on, the ingress takes only connections that open with the PROXY protocol where `ONEUPTIME_HTTP_PORT`, `STATUS_PAGE_HTTPS_PORT` and `ONEUPTIME_OTLP_GRPC_PORT` publish it, and drops any other:

```ini title="config.env"
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=10.0.0.0/8
```

`INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES` are the addresses the load balancer connects to this server from, separated by commas: the range of its private network, or its own addresses. OneUptime takes the visitor's address from the PROXY protocol only on connections from them, and a connection from anywhere else keeps its own. Then run `npm start`, which stops if the switch is on without an address.

Let nothing but the load balancer reach those ports, with your cloud provider's firewall: whoever reaches them from an address you trust can name any address as theirs.

This server's own requests, from the bundled probes, the check that ends `npm start` and `npm run doctor`, go to `127.0.0.1:7848`, where the ingress takes them without the PROXY protocol while it is on; `npm start` points the probes there, and says so. Keep `TRUSTED_PROXY_HOPS` as it is: a load balancer that sends the PROXY protocol adds no `X-Forwarded-For`.

The [standalone quickstart](#standalone-quickstart-no-clone-no-nodejs) takes both settings in its `.env`. Its probe reaches the ingress by its name on the quickstart's own network, so point it at the port that takes requests without the PROXY protocol there too, with `GLOBAL_PROBE_1_ONEUPTIME_URL=http://ingress:7848` in the same `.env`: otherwise it shows Disconnected and runs no monitor.

To turn it off, empty `INGRESS_PROXY_PROTOCOL` in `config.env`, turn it off at the load balancer, and run `npm start`.

When several people sign in from one private network address, the **OneUptime Health** page of the Admin Dashboard says so, with the setting that changes it.

## Behind an outbound proxy

When this server reaches the internet only through a proxy, three parts of OneUptime need it. Each takes it from a place of its own:

| What reaches the internet | Where its proxy is set |
| --- | --- |
| OneUptime's app and global Runner, and the worker, critical worker and telemetry writer of the scale overlay: email and SMS providers, Slack, Microsoft Teams, webhooks, AI providers and Let's Encrypt | `HTTPS_PROXY`, `HTTP_PROXY` and `NO_PROXY` in `config.env` |
| The probe, for the sites it monitors | `GLOBAL_PROBE_1_HTTPS_PROXY_URL`, `GLOBAL_PROBE_1_HTTP_PROXY_URL` and `GLOBAL_PROBE_1_NO_PROXY` in `config.env` |
| Docker, as it pulls OneUptime's images | The Docker daemon's own proxy |

Before it pulls anything, `npm start` warns when a proxy is set but the Docker daemon has none, and when your shell has a proxy that `config.env` does not name.

:::steps
### Set the proxy in config.env

```bash title="config.env"
HTTPS_PROXY=http://proxy.corp.example:3128
HTTP_PROXY=http://proxy.corp.example:3128
NO_PROXY=.corp.example,10.0.0.0/8
```

A user name and password go in the URL, percent-encoded: `http://user:p%40ss@proxy.corp.example:3128` for the password `p@ss`. Name the proxy by an address the containers reach. Inside a container, `127.0.0.1` and `localhost` are the container itself, not this server.

OneUptime's own services are always reached directly. `NO_PROXY` names the other hosts to reach directly, separated by commas: a name, a suffix such as `.corp.example`, or a range such as `10.0.0.0/8`. A `config.env` from before these lines does not have them: `npm run update` adds them.

### Give the Docker daemon the proxy

On Linux, open a drop-in for Docker's service:

```bash
sudo systemctl edit docker
```

Add these lines and save:

```ini
[Service]
Environment="HTTPS_PROXY=http://proxy.corp.example:3128"
Environment="HTTP_PROXY=http://proxy.corp.example:3128"
Environment="NO_PROXY=localhost,127.0.0.1"
```

Restart Docker. OneUptime's containers stop while it restarts:

```bash
sudo systemctl restart docker
```

`docker info` now shows the proxy as `HTTP Proxy` and `HTTPS Proxy`. On Docker Desktop, set it in Docker Desktop's own settings instead, under Resources, then Proxies.

### Start OneUptime

```bash
npm start
```

The containers are created again with the proxy. `docker compose restart` does not read `config.env` again.
:::

To see what the server uses, open the Support Bundle in the Admin Dashboard. Its `outboundProxy` names the proxy by host and port, never its user name or password, and lists the hosts reached directly whatever `NO_PROXY` says. See [Private Network Access](/docs/self-hosted/private-network-access#behind-an-outbound-proxy) for which connections use the proxy.

## Trust your own certificate authority

OneUptime trusts the public certificate authorities. A server whose certificate your own certificate authority signed is refused until OneUptime trusts that authority too: an SMTP relay, an SSO provider, a webhook, a site you monitor, or a proxy that inspects TLS. One setting makes every part of OneUptime trust it.

:::steps
### Put the certificates on the server

Copy the certificate of your certificate authority into the `certs` folder of the OneUptime folder, and let every user of the server read it:

```bash
cp /path/to/corp-root-ca.pem certs/ca-certificates.pem
chmod 644 certs/ca-certificates.pem
```

The file is in PEM form: it starts with `-----BEGIN CERTIFICATE-----`. To trust several authorities, put their certificates one after another in the file. A certificate in DER form converts with `openssl x509 -inform der -in ca.crt -out ca.pem`. Git leaves your files in the `certs` folder alone.

### Name the file in config.env

```bash title="config.env"
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

A path that does not start with `/` is read from the OneUptime folder. A `config.env` from before this setting does not have the line: `npm run update` adds it.

### Start OneUptime

```bash
npm start
```

`npm start` checks the file first. It stops when the file is missing or holds no certificate, and says how many certificate authorities OneUptime trusts.
:::

Docker Compose mounts the file, read-only, in the app, the ingress, the probes and the global Runner, and in the worker, the critical worker and the telemetry writer of the scale overlay. Each of them trusts it besides the public certificate authorities: for email, single sign-on, webhooks, AI providers, Let's Encrypt and every monitor. As they start, the probes also give it to the browsers of synthetic monitors. The [standalone quickstart](#standalone-quickstart-no-clone-no-nodejs) mounts no such file: to trust a certificate authority of your own, run OneUptime with the installer.

Each container reads the file as it starts. After you change what the file holds, restart OneUptime:

```bash
npm stop
npm start
```

`NODE_EXTRA_CA_CERTS` and `NODE_TLS_REJECT_UNAUTHORIZED` in `config.env` reach no container, so they change nothing: `npm run doctor` says so when it finds them. Do not turn certificate checks off to reach such a server. Anyone on the network could then read and change what OneUptime sends.

`TWILIO_CA_BUNDLE`, when set, names the only certificate authorities that OneUptime's requests to Twilio trust: not the public ones, and not yours. Leave it empty, and those requests trust both.

**OneUptime Health** in the Admin Dashboard warns 30 days before one of your certificate authorities expires, and says when one has expired or the file cannot be read. The Support Bundle lists them in `trustedCaCertificates`: the name, issuer, expiry date and fingerprint of each one, never the file itself.

## प्रोडक्शन चेकलिस्ट

Docker Compose एक सर्वर पर हर सेवा की एक ही कॉपी चलाता है, जो छोटी टीमों और होमलैब के लिए ठीक है। इस पर निर्भर होने से पहले यह सूची देख लें।

| क्षेत्र | क्या करें |
| --- | --- |
| **सीक्रेट** | `config.env` का कोई भी मान अब `please-change-this-to-random-value` प्लेसहोल्डर नहीं है। देखें [रैंडम सीक्रेट बनाएँ](#रैंडम-सीक्रेट-बनाएँ), और जो इंस्टॉलेशन प्लेसहोल्डर वाले `DATABASE_PASSWORD` के साथ शुरू हुआ, उसके लिए [डेटाबेस पासवर्ड बदलें](#डेटाबेस-पासवर्ड-बदलें)। |
| **HTTPS** | लोग OneUptime तक HTTPS से पहुँचते हैं और `HTTP_PROTOCOL=https` सेट है। देखें [HTTPS सेट अप करें](#https-सेट-अप-करें)। |
| **साइन-अप** | आपकी टीम के खाते बन जाने के बाद, Admin Dashboard में **सेटिंग्स > प्रमाणीकरण** के तहत **साइन अप करने दें** बंद करें। |
| **साइन-इन लिंक** | साइन-इन पेज लोगों को ईमेल पर ऐसा लिंक भेजने का विकल्प देता है जिससे वे साइन इन करते हैं, और इसके लिए मेल सर्वर चाहिए। अगर आप यह नहीं चाहते, तो Admin Dashboard में **सेटिंग्स > प्रमाणीकरण** के तहत **लोगों को ईमेल किए गए लिंक से साइन इन करने दें** बंद करें। देखें [ईमेल किए गए लिंक से साइन इन करें](/docs/introduction/your-account#ईमेल-किए-गए-लिंक-से-साइन-इन-करें)। |
| **फ़ायरवॉल** | इंटरनेट के लिए सिर्फ़ पोर्ट 80 और 443 (और SSH) खुले हैं। OneUptime PostgreSQL का पोर्ट 5400 सिर्फ़ `127.0.0.1` पर प्रकाशित करता है। आप जो भी दूसरा पोर्ट प्रकाशित करें, उसे अपने क्लाउड प्रदाता के फ़ायरवॉल से बंद करें: `ufw` नियम उन पोर्ट पर लागू नहीं होते जिन्हें Docker प्रकाशित करता है। |
| **Start at boot** | Docker starts at every boot, so OneUptime comes back after a reboot. On a server with systemd, `systemctl is-enabled docker` prints `enabled`; if it does not, run `sudo systemctl enable docker`. The installer turns this on, and `npm start` and `npm run doctor` say when it is off. |
| **विज़िटर के पते** | Admin Dashboard का **OneUptime स्वास्थ्य** पेज यह नहीं बताता कि कई लोग एक ही पते से साइन इन करते हैं। [विज़िटर के पते](#विज़िटर-के-पते) देखें। |
| **बैकअप** | PostgreSQL का बैकअप हर दिन होता है और कॉपियाँ सर्वर से बाहर जाती हैं। देखें [बैकअप और रीस्टोर](#बैकअप-और-रीस्टोर)। A restore has been rehearsed: see [Disaster Recovery](/docs/installation/disaster-recovery#rehearse-a-restore). |
| **ईमेल** | Admin Dashboard में **सेटिंग्स > सूचनाएँ > ईमेल** के तहत एक मेल सर्वर सेट है, ताकि OneUptime निमंत्रण और सूचनाएँ भेज सके। देखें [SMTP](/docs/emails/smtp)। |
| **डिस्क** | ख़ाली जगह पर नज़र रखी जाती है। ClickHouse आपकी रखी टेलीमेट्री के साथ बढ़ता है (देखें [साइज़िंग और क्षमता नियोजन](/docs/installation/sizing)); हर कंटेनर का लॉग 50 MB (3 रोटेटेड फ़ाइलें) तक सीमित है। Docker's data root is on a disk with room to grow: see [Put OneUptime's data on its own disk](#put-oneuptimes-data-on-its-own-disk). |
| **अपडेट** | OneUptime हफ़्ते में कम से कम एक बार अपडेट होता है। रिलीज़ अक्सर आती हैं। देखें [OneUptime अपडेट करें](#oneuptime-अपडेट-करें)। |
| **हाई अवेलेबिलिटी** | अगर इसकी ज़रूरत है, तो Kubernetes पर [Helm चार्ट](https://artifacthub.io/packages/helm/oneuptime/oneuptime) पर जाएँ। See [Move OneUptime](/docs/installation/move). |

### डेटाबेस पासवर्ड बदलें

PostgreSQL वही पासवर्ड रखता है जिसके साथ उसे बनाया गया था, इसलिए `config.env` में सिर्फ़ `DATABASE_PASSWORD` बदलने से OneUptime अपने डेटाबेस तक नहीं पहुँच पाता। प्लेसहोल्डर के साथ शुरू हुए इंस्टॉलेशन को उसका अपना पासवर्ड देने के लिए, उसे PostgreSQL में और `config.env` में एक साथ बदलें, फिर OneUptime को दोबारा शुरू करें:

```bash
NEW_PASSWORD=$(openssl rand -hex 32) &&
  echo "ALTER USER CURRENT_USER PASSWORD '$NEW_PASSWORD';" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -v ON_ERROR_STOP=1 -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"' &&
  sed -i "s/^DATABASE_PASSWORD=.*/DATABASE_PASSWORD=$NEW_PASSWORD/" config.env
npm start
```

अगर आपने `DATABASE_BACKUP_PASSWORD` और `DATABASE_RESTORE_PASSWORD` सेट किए हैं, तो उन्हें भी नया मान दें।

## बैकअप और रीस्टोर

PostgreSQL holds everything you configure: monitors, incidents, status pages, users. `npm run backup` dumps it to a file in the `Backups` folder, and `npm start` schedules it every night. The Enterprise Edition can also back up PostgreSQL and ClickHouse on a schedule, to storage you own, from the Admin Dashboard: see [Backups](/docs/installation/backups). [Disaster Recovery](/docs/installation/disaster-recovery) says how much each way of backing up can lose, and how to rehearse a restore.

:::steps
### बैकअप स्क्रिप्ट को डेटाबेस पासवर्ड दें

`DATABASE_PASSWORD` को अपने-आप उपयोग करने के लिए `config.env` में `DATABASE_BACKUP_PASSWORD` खाली छोड़ दें (या यदि PostgreSQL बाहरी है तो अलग पासवर्ड सेट करें)।

### बैकअप चलाएँ

```bash
npm run backup
```

It runs Docker directly without `sudo` and writes `Backups/db-<date>T<time>Z-v<version>.backup`, named for when it started, in UTC, and the OneUptime version that made it. After a good backup it deletes the ones made more than `BACKUP_KEEP_DAYS` days before it (14 by default; 0 keeps them all), and it refuses to start when the folder has less room than the last backup's size and a fifth more, rather than fill the disk the database lives on. Back up `config.env` (especially `ENCRYPTION_SECRET`) separately.

हर रन OneUptime को बताता है कि वह कैसा रहा, इसलिए Admin Dashboard में सर्वर सेटअप दिखाता है कि पिछला बैकअप कब पूरा हुआ, और बताता है जब कोई बैकअप विफल हुआ हो या पिछला बैकअप एक हफ़्ते से ज़्यादा पुराना हो। जिस रन का dump विफल हुआ, वह यह बताता है और एक त्रुटि के साथ खत्म होता है, ताकि cron job भी जान सके।

### Check the nightly backup

`npm start` schedules `npm run backup` every day at 03:00, this server's time: with a systemd timer, `oneuptime-backup.timer`, when it runs as root, else in `/etc/cron.d/oneuptime-backup`, else in your crontab. Each scheduled run writes what it did to `Backups/backup.log`, and leaves 2 GB free on the disk besides its dump (a tenth of a disk smaller than 20 GB): when there is less room, it makes no dump, and Server Setup says the backup failed for lack of disk space. Where it is a systemd timer, this says when it runs next:

```bash
systemctl list-timers oneuptime-backup.timer
```

In a crontab, `crontab -l` shows it. To back up at another time, set `BACKUP_AT` in `config.env` (such as `BACKUP_AT=01:30`) and run `npm start`. To turn the schedule off, set `BACKUP_SCHEDULE=off` and run `npm start`. `npm run doctor` says when the schedule is missing or out of date, and `npm run doctor -- --fix` puts it back. `npm start` schedules nothing while the Enterprise Edition's scheduled backups are on, or while a cron job of your own runs `npm run backup`. `backup.sh` and `restore.sh` run from their own folder, so `bash /opt/oneuptime/backup.sh` works from any folder.

### Check that a backup restores

A backup that was written is not yet a backup that restores. To check one, run:

```bash
npm run backup -- --verify
```

After the backup, it restores the dump into a scratch PostgreSQL in Docker, with `pg_restore --exit-on-error`, counts its projects, and removes the scratch PostgreSQL. Nothing OneUptime uses changes. When the dump does not restore, the run says why and ends with an error, and the dump is kept. Set `BACKUP_VERIFY=weekly` in `config.env`, and the nightly backup checks its dump once a week, and every night after a check that did not pass.

The check needs free disk space where Docker keeps its data, for a second copy of the database. When there is not enough, or Docker cannot start the scratch PostgreSQL, the check does not run: the run says why and ends with an error, and the backup is kept. Each check tells OneUptime how it went, so Server Setup shows when a backup last restored and how long the restore took. With `BACKUP_VERIFY=weekly` and no check passed in 30 days, Server Setup says the backups are not proven restorable.

### बैकअप को सर्वर से बाहर कॉपी करें

डेटाबेस वाली डिस्क पर रखा बैकअप उस डिस्क के ख़राब होने पर नहीं बचता।

Set `BACKUP_OFFSITE_DESTINATION` in `config.env`, and `npm run backup` copies each backup it makes there, checks that the copy is the backup's size, and deletes the copies there made more than `BACKUP_KEEP_DAYS` days before it, never the one it just made. It copies with rclone, in the `rclone/rclone` Docker image, so there is nothing to install. Left empty, as it ships, the backups stay on this server only. `BACKUP_OFFSITE_DESTINATION` is one of:

- `s3://my-bucket/oneuptime`: a folder in an Amazon S3 bucket. Put the bucket's region in `BACKUP_OFFSITE_REGION` (`us-east-1` when empty), and an access key in `BACKUP_OFFSITE_ACCESS_KEY_ID` and `BACKUP_OFFSITE_SECRET_ACCESS_KEY`, or neither on a server whose instance role may use the bucket.
- The same in storage that speaks S3, such as MinIO, Cloudflare R2, Backblaze B2 or Wasabi, with its address in `BACKUP_OFFSITE_ENDPOINT`, such as `https://<account-id>.r2.cloudflarestorage.com`.
- `sftp://backup@nas.example.com/oneuptime`: a folder on a server you reach over SSH. The path is from the root of that server, so `sftp://backup@nas.example.com/~/oneuptime` is a folder in the home folder of `backup`, and `nas.example.com:2222` connects to port 2222. It signs in with the private key `BACKUP_OFFSITE_SSH_KEY` names, else `~/.ssh/id_ed25519`, `id_ecdsa` or `id_rsa`, and only to a server whose key is in `~/.ssh/known_hosts`: connect to it once with `ssh` to put it there. These are the files of the user that runs the backup; the nightly backup runs as the user that ran `npm start`.
- `/mnt/nas/oneuptime`: a folder on this server, such as a network share mounted there.

```bash title="config.env"
BACKUP_OFFSITE_DESTINATION=s3://my-bucket/oneuptime
BACKUP_OFFSITE_REGION=eu-west-1
BACKUP_OFFSITE_ACCESS_KEY_ID=your-access-key-id
BACKUP_OFFSITE_SECRET_ACCESS_KEY=your-secret-access-key
```

The key, or the SSH account, needs to write, read, list and delete files there. `npm run doctor` does each of these with a test file, and says which failed, so a mistake shows before the night's backup. The keys and the passphrase are never shown, or written to `Backups/backup.log`. Only the PostgreSQL backup is copied: the ClickHouse backups described below are not.

When a copy fails, the backup stays in the `Backups` folder, the run says why and ends with an error, and Server Setup shows the backup as failing: it says the last backup was not copied off the server. Otherwise Server Setup says whether the last backup was copied off the server, or is on this server only.

To copy `config.env` too, with the `ENCRYPTION_SECRET` a restore needs, set `BACKUP_OFFSITE_INCLUDE_CONFIG=true` and a long passphrase in `BACKUP_OFFSITE_PASSPHRASE`. Beside each backup, `config.env` is copied encrypted with that passphrase, as `config-<date>T<time>Z-v<version>.env.enc`. To read it, with OpenSSL 1.1.1 or later, which asks for the passphrase:

```bash
openssl enc -d -aes-256-cbc -md sha256 -pbkdf2 -iter 600000 -in config-<date>T<time>Z-v<version>.env.enc -out config.env
```

Keep the passphrase somewhere other than this server, such as a password manager: without it, the copy of `config.env` cannot be read.
:::

सिर्फ़ सर्वर ही PostgreSQL तक पहुँचता है: वह `127.0.0.1` के पोर्ट 5400 पर जवाब देता है। किसी दूसरी मशीन से उसका बैकअप लेने के लिए, उस मशीन से SSH टनल खोलें, फिर उसी मशीन के अपने पोर्ट 5400 से कनेक्ट करें:

```bash
ssh -N -L 5400:127.0.0.1:5400 you@oneuptime.example.com
```

:::details PostgreSQL को किसी निजी नेटवर्क के पते पर प्रकाशित करें
अगर आपके निजी नेटवर्क के किसी टूल को बिना टनल के PostgreSQL तक पहुँचना है, तो उसे उस नेटवर्क में सर्वर के पते पर भी, एक अलग पोर्ट पर, प्रकाशित करें। `docker-compose.yml` के बगल में `docker-compose.override.yml` बनाएँ; `npm start` और `npm run update` उसे पढ़ते हैं:

```yaml title="docker-compose.override.yml"
services:
  postgres:
    ports:
      - "10.0.0.5:5401:5432"
```

`10.0.0.5` की जगह सर्वर का अपना निजी पता लिखें, कभी कोई सार्वजनिक पता नहीं, और पहले PostgreSQL को उसका अपना पासवर्ड दें (देखें [डेटाबेस पासवर्ड बदलें](#डेटाबेस-पासवर्ड-बदलें))। फिर `npm start` चलाएँ, और PostgreSQL उस पते के पोर्ट 5401 पर भी जवाब देगा।
:::

ClickHouse आपकी टेलीमेट्री को Docker वॉल्यूम `oneuptime_clickhouse` में रखता है। PostgreSQL के साथ ClickHouse का बैकअप लेने के लिए:

- **छोटे इंस्टेंस**: प्रत्येक ClickHouse टेबल को `Backups/clickhouse-<date>T<time>Z-v<version>/` में एक्सपोर्ट करने के लिए `--with-clickhouse` पास करें (`npm run backup -- --with-clickhouse`, या `config.env` में `BACKUP_CLICKHOUSE=true` सेट करें)।
- **बड़े टेलीमेट्री वॉल्यूम (नेटिव `BACKUP DATABASE`)**: `config.env` में `CLICKHOUSE_BACKUP_DESTINATION` को उस जगह पर सेट करें जहाँ ClickHouse बैकअप लिखता है, और `npm run backup -- --clickhouse-native-backup` चलाएँ (या `CLICKHOUSE_NATIVE_BACKUP=true` सेट करें)। `File('clickhouse-{BACKUP}/')` उसे `oneuptime_clickhouse` वॉल्यूम में रखता है, और इसके लिए कुछ सेट अप नहीं करना पड़ता; `S3('https://my-bucket.s3.amazonaws.com/oneuptime/clickhouse-{BACKUP}', 'ACCESS_KEY', 'SECRET_KEY')` उसे सर्वर से बाहर रखता है। ClickHouse उसे कम्प्रेस करके लिखता है, पंक्तियों को स्क्रिप्ट से होकर भेजे बिना।

`--with-clickhouse` पंक्तियाँ रखने वाली हर टेबल को केवल एक बार सहेजता है, उनके ऊपर बनी टेबल और व्यू को नहीं, जिन्हें OneUptime ख़ुद फिर से बनाता है। पंक्तियाँ बिना कम्प्रेशन के लिखी जाती हैं, और जब फ़ोल्डर में उनके लिए जगह नहीं होती तो रन मना कर दिया जाता है। दोनों में से कोई भी तरीका Security Events के पता और उपयोगकर्ता वॉल्ट नहीं सहेजता, जो केवल 30 दिनों तक याद रखते हैं कि कोई पता या उपयोगकर्ता कौन था।

नेटिव बैकअप के गंतव्य में `{BACKUP}` डंप का नाम बन जाता है, इसलिए हर बैकअप की अपनी जगह होती है: ClickHouse किसी बैकअप के ऊपर नहीं लिखता, इसलिए `{DAY}` वाला गंतव्य एक महीने बाद विफल हो जाता है, जब उस दिन का बैकअप वहाँ पहले से होता है। `File(...)` बैकअप को ClickHouse की डिस्क पर जगह चाहिए, और जगह कम होने पर रन मना कर दिया जाता है; यह अपने डंप के साथ हटा दिया जाता है। S3 में रखा बैकअप तब तक रहता है जब तक बकेट के अपने लाइफ़साइकल नियम उसे हटा नहीं देते। कुंजियाँ कभी किसी कमांड लाइन पर या बैकअप के आउटपुट में नहीं दिखतीं।

When the ClickHouse part of a run fails, the run ends with an error, and Server Setup shows the backup as failing: it says PostgreSQL was backed up but the ClickHouse backup failed.

PostgreSQL के साथ ClickHouse को रिस्टोर करने के लिए `npm run restore -- --with-clickhouse` चलाएँ। यह एक्सपोर्ट को एक नए ClickHouse डेटाबेस में रिस्टोर करता है, और उसके बाद ही उसे OneUptime के डेटाबेस की जगह रखता है, जिसे वह उसके मटीरियलाइज़्ड व्यू के बिना `oneuptime_old_<time>` के रूप में रखता है। अगर कोई चरण विफल होता है, तो ClickHouse का डेटाबेस जैसा था वैसा ही रहता है। जब आप रिस्टोर किए गए डेटा से संतुष्ट हों, तो रिस्टोर के अंत में छपे कमांड से पुराने डेटाबेस को हटा दें।

इसके बजाय नेटिव बैकअप रिस्टोर करने के लिए `npm run restore -- --clickhouse-native-restore` चलाएँ: यह उसी तरह रिस्टोर होता है। बैकअप अपनी कुंजियों के बिना लिखता है कि वह कहाँ गया, डंप के बगल में `Backups/clickhouse-<date>T<time>Z-v<version>/native-backup.txt` में, इसलिए S3 वाला बैकअप `CLICKHOUSE_BACKUP_DESTINATION` की कुंजियों से रिस्टोर होता है। जब बैकअप में कोई एक्सपोर्ट नहीं होता, तो `--with-clickhouse` भी उसे रिस्टोर करता है। किसी और जगह से रिस्टोर करने के लिए उसका नाम दें: `npm run restore -- --clickhouse-native-restore="File('clickhouse-2026-12-01T0215Z-v18.3.0/')"`।

To restore PostgreSQL, keep PostgreSQL running and set `DATABASE_RESTORE_*` in `config.env` (leaving `DATABASE_RESTORE_PASSWORD` empty reuses `DATABASE_PASSWORD`). Then run `npm run restore` (or `bash restore.sh`): it restores the newest backup in the `Backups` folder, and before it asks, it shows when that backup was made, how old it is, its size and the version that made it, and lists the five newest. To restore another one, name it: `npm run restore -- db-2026-12-01T0215Z-v18.3.0.backup`, or set `DATABASE_RESTORE_FILENAME` to its name. Backups an older release named `db-<day of the month>.backup` restore the same way. Before it asks, it also checks that `ENCRYPTION_SECRET` is the key the backup was encrypted with, and stops when it is not: set `ENCRYPTION_SECRET` to the value it had on the installation that made the backup, then run it again.

The restore stops OneUptime itself, and starts it again at the end, so leave it running. Before it changes anything, it saves the database as it is to `Backups/before-restore-<date>T<time>Z-v<version>.backup` (`npm run restore -- --no-safety-backup` skips this). It restores the backup into a new database, brings that up to the version of OneUptime installed, and only then puts it in the place of OneUptime's database, which it keeps as `oneuptimedb_old_<time>`. If a step fails, it says which, and OneUptime's database stays as it was. Once you are happy with the restored data, drop the old database with the command the restore prints at the end.

A backup restores onto the version of OneUptime that made it, or a newer one. To go back to an older version, set `APP_TAG` in `config.env` to it and run `npm run update` first, then restore a backup that version made. With PostgreSQL of your own (`DATABASE_RESTORE_HOST`), its user needs the right to create databases (`ALTER USER <user> CREATEDB;`), and has to own OneUptime's database or be a superuser.

> [!CAUTION]
> `restore.sh` replaces the whole database with the backup: whatever changed since the backup was made is gone from OneUptime. It asks before it starts; check the backup and the database name it shows.

## सिर्फ़ वही चलाएँ जिसकी आपको ज़रूरत है

कई सर्वर OneUptime को एक ही काम के लिए चलाते हैं, जैसे वेबसाइटों पर नज़र रखना और स्थिति पृष्ठ प्रकाशित करना। मास्टर एडमिन उन उत्पादों को, जिन्हें कोई इस्तेमाल नहीं करता, सर्वर के सभी प्रोजेक्ट के लिए एक साथ बंद कर सकता है, Admin Dashboard में **सेटिंग्स > उत्पाद** के तहत।

- **प्रीसेट** एक क्लिक में हर स्विच सेट करते हैं: **मॉनिटरिंग और स्थिति पृष्ठ** मॉनिटर, घटनाएं, ऑन-कॉल, स्थिति पृष्ठ और अनुसूचित रखरखाव रखता है; **घटना प्रतिक्रिया** अलर्ट, SLOs, वर्कफ़्लो और रनबुक जोड़ता है; **सब कुछ** हर उत्पाद रखता है। **उत्पाद एक-एक करके चुनें** किसी एक उत्पाद को चालू या बंद करता है। उपयोगकर्ता, टीमें और प्रोजेक्ट सेटिंग्स हमेशा चालू रहते हैं।
- बंद उत्पाद हर प्रोजेक्ट के **उत्पाद** मेनू से, मुख्य पृष्ठ से और खोज से हट जाता है, और **प्रोजेक्ट सेटिंग्स > उत्पाद** उसे बंद दिखाता है। उसके किसी पेज का लिंक बताता है कि यह उत्पाद इस सर्वर पर बंद है और उसे कौन चालू कर सकता है।
- API, वर्कफ़्लो और Slack, Microsoft Teams व Mattermost ऐप उत्पाद के रिकॉर्ड बनाने, बदलने या हटाने से इनकार करते हैं, और AI से पूछें उसे छोड़ देता है। पढ़ना अब भी काम करता है, क्योंकि चालू रहने वाले उत्पाद दूसरों के रिकॉर्ड दिखाते हैं: कोई घटना अपने मॉनिटरों के नाम बताती है।
- OneUptime AI उत्पाद पर कोई काम शुरू नहीं करता: न कोई जाँच, न पोस्टमॉर्टम का मसौदा, न कोई सुधार, न कोड सुधार और न कोई इनसाइट। जब तक रनबुक बंद है, कोई रनबुक अब भी अपने शेड्यूल, वेबहुक और नियमों से चलती है, और कुछ और उसे शुरू नहीं करता: न कोई व्यक्ति, न स्वचालित सुधार, न OneUptime AI और न कोई सुरक्षा प्लेबुक।
- कुछ भी हटाया नहीं जाता, और जो पहले से चल रहा है वह चलता रहता है: मॉनिटर जाँच करते रहते हैं, प्रकाशित स्थिति पृष्ठ चालू रहते हैं, और टेलीमेट्री आती रहती है, जब तक कि आप इनजेस्ट भी न रोकें। फिर से चालू किया गया उत्पाद वैसा ही लौटता है जैसा वह था।

उत्पादों को कोड के रूप में सेट करने के लिए, `config.env` में `SERVER_PRODUCTS` (Helm: `products.onThisServer`) को `everything`, `monitoring-and-status-pages`, `incident-response` पर सेट करें, या चालू रखने वाले उत्पादों की कुंजियों पर, जैसे `monitors,incidents,on-call,status-pages`। यह एक शुरुआती मान है: जैसे ही कोई एडमिन **सेटिंग्स > उत्पाद** सहेजता है, वही लागू होता है जो उसने सहेजा।

### मॉनिटरिंग और स्थिति पृष्ठ प्रोफ़ाइल

ऐसे सर्वर के लिए जो सिर्फ़ वेबसाइटों और API पर नज़र रखता है और स्थिति पृष्ठ प्रकाशित करता है, `config.env` में ये सेट करें, फिर `npm start` चलाएँ:

```bash
SERVER_PRODUCTS=monitoring-and-status-pages
DISABLE_TELEMETRY_INGESTION=true
GLOBAL_RUNNER_REPLICAS=0
MQTT_INGEST_ENABLED=false
```

| सेटिंग | यह क्या करती है |
| --- | --- |
| `SERVER_PRODUCTS=monitoring-and-status-pages` | हर प्रोजेक्ट में मॉनिटर, घटनाएं, ऑन-कॉल, स्थिति पृष्ठ और अनुसूचित रखरखाव मिलते हैं। |
| `DISABLE_TELEMETRY_INGESTION=true` | OneUptime उसे भेजे गए लॉग, मेट्रिक्स, ट्रेस या प्रोफ़ाइल में से कुछ भी नहीं रखता। प्रोब जो SNMP ट्रैप आगे भेजते हैं, वे भी लॉग के रूप में नहीं रखे जाते, पर उन पर नज़र रखने वाले मॉनिटरों के ज़रिए अब भी घटनाएँ और अलर्ट बनाते हैं। लॉग, मेट्रिक्स, ट्रेस, प्रदर्शन प्रोफ़ाइल और अपवाद बंद दिखते हैं। |
| `GLOBAL_RUNNER_REPLICAS=0` | `global-runner` सेवा शुरू नहीं होती। इसे सिर्फ़ रनबुक और OneUptime AI के कोड सुधार इस्तेमाल करते हैं। |
| `MQTT_INGEST_ENABLED=false` | वे MQTT लिसनर बंद हो जाते हैं जिन पर IoT डिवाइस डेटा भेजते हैं। |

छह सेवाएँ अब भी चलती हैं: `ingress`, `app`, `probe-1`, `postgres`, `clickhouse` और `valkey`। ClickHouse बना रहता है, क्योंकि मॉनिटर अपने नतीजे और लॉग उसी में रखते हैं। Kubernetes पर, अपनी Helm values में `products.onThisServer: monitoring-and-status-pages`, `telemetry.disableIngestion: true` और `globalRunner.enabled: false` सेट करें।

**इसे क्या चाहिए।** रिलीज़ 18.3.0 पर Docker Compose के साथ मापा गया, हर सेवा को उन्हीं 4 CPU कोर तक सीमित रखकर, जैसे 4 कोर वाले सर्वर पर। मेमोरी वह है जो `docker stats` बताता है, 30 सेकंड के अंतर पर ली गई पाँच रीडिंग का औसत:

| सेवा | खाली समय में | 100 मॉनिटर के साथ |
| --- | --- | --- |
| `ingress` | 397 MiB | 389 MiB |
| `app` | 623 MiB | 659 MiB |
| `probe-1` | 196 MiB | 173 MiB |
| `postgres` | 186 MiB | 198 MiB |
| `clickhouse` | 550 MiB | 574 MiB |
| `valkey` | 12 MiB | 13 MiB |
| कुल | 1,964 MiB | 2,006 MiB |

खाली समय का मतलब है OneUptime के तैयार होने के 10 मिनट बाद, बिना किसी मॉनिटर के। 100 मॉनिटर के साथ का मतलब है हर मिनट जाँच करने वाले 100 Website मॉनिटर और उन्हें दिखाने वाला एक सार्वजनिक स्थिति पृष्ठ जोड़ने के 30 मिनट बाद। OneUptime शुरू होते समय सेवाएँ एक-दो मिनट तक ज़्यादा इस्तेमाल करती हैं: मिलाकर अधिकतम 3,639 MiB। खाली समय में किसी भी सेवा ने एक CPU कोर के दसवें हिस्से से ज़्यादा इस्तेमाल नहीं किया।

उन 30 मिनटों के बाद PostgreSQL के डेटा ने 189 MiB और ClickHouse के डेटा ने 322 MiB लिए, जिसमें लगभग सब ClickHouse के अपने लॉग थे: मॉनिटरों की जाँचों ने 2 MiB से कम लिया।

तो यह प्रोफ़ाइल 4 CPU कोर और 6 GB मेमोरी वाले सर्वर पर चलती है, और सिस्टम, Docker और एक अपडेट के लिए जगह भी बचती है। `ingress` में nginx हर कोर के लिए एक worker शुरू करता है, इसलिए ज़्यादा कोर वाले सर्वर पर वह ज़्यादा इस्तेमाल करता है: 32 कोर पर लगभग 655 MiB।

अपनी डिफ़ॉल्ट सेटिंग्स के साथ एक प्रोब एक साथ ज़्यादा से ज़्यादा 50 मॉनिटर जाँचता है: 5 worker (`GLOBAL_PROBE_1_MONITORING_WORKERS`), हर एक में 10 मॉनिटर (`GLOBAL_PROBE_1_MONITOR_FETCH_LIMIT`)। वह जगह मिलते ही और माँगता है, जिससे वह एक मिनट में 50 मॉनिटर तक सीमित नहीं रहता: हर मिनट जाँचे जाने वाले 252 वेबसाइट, API और पोर्ट मॉनिटरों के साथ मापने पर, उसने उनमें से हर एक को हर मिनट जाँचा। ऊपर के माप में ये डिफ़ॉल्ट सेटिंग्स ही रहीं: प्रोब ने 100 में से हर मॉनिटर को हर मिनट जाँचा। पीछे रह जाने वाला प्रोब एडमिन डैशबोर्ड के OneUptime स्वास्थ्य में यह बताता है: `config.env` में दोनों में से कोई भी सेटिंग बढ़ाएँ, ताकि वह एक साथ ज़्यादा जाँचे।

## मेमोरी सीमाएँ

जिस सर्वर पर Docker के पास 16 GB से कम मेमोरी है, वहाँ `npm start` हर सेवा को उसकी अपनी मेमोरी सीमा देता है और उसे `config.env` में लिखता है। तब किसी व्यस्त पल में एक सेवा पूरे सर्वर की मेमोरी खत्म करने के बजाय अपनी ही सीमा में काम करती है। PostgreSQL के साझा बफ़र के साथ, ये सीमाएँ मिलकर मेमोरी का लगभग चार-पाँचवाँ हिस्सा होती हैं, और `npm start` बताता है कि उसने क्या सेट किया।

| सेटिंग | यह किसे सीमित करती है | मेमोरी में हिस्सा | कम से कम |
| --- | --- | --- | --- |
| `APP_NODE_MAX_HEAP_MB` | `app` का Node.js हीप, MB में | 1/4 | 1536 MB |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse, बाइट में | 1/3 | 1024 MB |
| `VALKEY_MAX_MEMORY` | Valkey | 1/16 | 256 MB |
| `GLOBAL_PROBE_1_NODE_MAX_HEAP_MB` | `probe-1` का Node.js हीप, MB में | 1/16 | 384 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | पूरा `probe-1`: उसकी Node.js प्रोसेस और उसके सिंथेटिक रन के ब्राउज़र | — | 2048 MB |
| `INGRESS_NODE_MAX_HEAP_MB` | `ingress` का Node.js हीप, MB में | 1/20 | 384 MB |
| `GLOBAL_RUNNER_NODE_MAX_HEAP_MB` | `global-runner` का Node.js हीप, MB में | 1/20 | 384 MB |

`GLOBAL_PROBE_1_MEMORY_LIMIT` हर उस सर्वर पर 2048 MB होती है जहाँ इसे सेट किया जाता है: प्रोब और 1.5 GiB तक के एक सिंथेटिक रन के लिए जगह, इसलिए `probe-1` अपने सिंथेटिक रन एक-एक करके चलाता है, और शुरू होते समय उसका लॉग यही बताता है। यह उस चार-पाँचवें हिस्से में शामिल नहीं है, क्योंकि किसी रन का ब्राउज़र, आमतौर पर 600 से 900 MiB, अपनी मेमोरी केवल तब तक लेता है जब तक रन चलता है। जब तक `config.env` में `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY` या `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES` सेट है, `npm start` `probe-1` को कोई सीमा नहीं देता, और हर शुरुआत पर यह बताता है: रिलीज़ 18.3.0 या उससे पहले की `config.env` इन्हें `4` और `1610612736` पर सेट करती है, यानी एक साथ चार रन, हर एक 1.5 GiB तक, जो 2048 MB में नहीं समा सकते। सीमा सेट करवाने के लिए दोनों को खाली कर दें।

`npm start` fills a setting that is empty or missing, and keeps a value you set: a setting you empty is sized again at the next start. 16 GB या उससे अधिक पर यह कोई सेटिंग सेट नहीं करता, और हर सेवा अपना डिफ़ॉल्ट रखती है। कम-RAM ओवरले के साथ भी यह कोई सेटिंग सेट नहीं करता, क्योंकि वह ओवरले हर कंटेनर को खुद सीमित करता है। इन सेटिंग्स से पहले के इंस्टॉलेशन में `VALKEY_MAX_MEMORY=2gb` `config.env` में होता है, जिसे `npm start` बनाए रखता है: जब यह बताए कि सीमाएँ मिलकर मेमोरी का बहुत बड़ा हिस्सा हैं, तो उस सेटिंग को खाली कर दें।

`npm start` also writes the memory it sized the limits for into `config.env`, as `ONEUPTIME_MEMORY_SIZED_FOR`. When Docker's memory moves by more than 5%, as when you resize the server, it sizes again each limit that still has the value it wrote. With 16 GB or more, and without the scale overlay, it empties them, so each service takes its own default again. It prints each limit it changed. A limit you changed stays as you set it; when it is less than half of what `npm start` would give it, `npm start` says so at every start.

अपनी सीमा से अधिक मेमोरी चाहने वाली Node.js सेवा अपने लॉग में `JavaScript heap out of memory` के साथ रुक जाती है और फिर से शुरू होती है। अगर वह बार-बार फिर से शुरू होती रहे, तो `npm run doctor` बताता है कि कौन-सी सेटिंग बढ़ानी है। ClickHouse ऐसी क्वेरी को मना कर देता है जो उसे उसकी सीमा से आगे ले जाए, और भरा हुआ Valkey लिखने से मना कर देता है, जिन्हें टेलीमेट्री भेजने वाले फिर से आज़माते हैं। `probe-2` takes `GLOBAL_PROBE_2_NODE_MAX_HEAP_MB`, which `npm start` leaves to you.

With the scale overlay, `npm start` sizes the limits on every server, 16 GB or more too, and the heaps of the overlay's `worker` and `telemetry-writer` services with them. Its Valkey takes `SCALE_VALKEY_MAX_MEMORY`, 4 GB when empty, instead of `VALKEY_MAX_MEMORY`, and PostgreSQL 1 GB of shared buffers. So the others take smaller shares, a heap once for each replica, and ClickHouse takes what is left of 85% of the memory. No heap gets more than 8096 MB, the images' own default.

| Setting | What it limits | Share of the memory | At least |
| --- | --- | --- | --- |
| `APP_NODE_MAX_HEAP_MB` | The Node.js heap of `app`, in MB | 1/8 | 1536 MB |
| `WORKER_NODE_MAX_HEAP_MB` | The Node.js heap of each `worker`, in MB | 1/28 | 512 MB |
| `CRITICAL_WORKER_NODE_MAX_HEAP_MB` | The Node.js heap of each `critical-worker`, in MB | 1/28 | 512 MB |
| `TELEMETRY_WRITER_NODE_MAX_HEAP_MB` | The Node.js heap of each `telemetry-writer`, in MB | 1/40 | 384 MB |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse, in bytes | The rest of 85% | 1024 MB |
| `GLOBAL_PROBE_1_NODE_MAX_HEAP_MB` | The Node.js heap of `probe-1`, in MB | 1/32 | 384 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | All of `probe-1`: its Node.js process and its synthetic checks' browsers | 1/8 | 2048 MB |
| `INGRESS_NODE_MAX_HEAP_MB` | The Node.js heap of `ingress`, in MB | 1/40 | 384 MB |
| `GLOBAL_RUNNER_NODE_MAX_HEAP_MB` | The Node.js heap of each `global-runner`, in MB | 1/40 | 384 MB |

On a 16 GB server with both tiers at their two replicas, the limits come to 85% of the memory. `probe-1` runs one synthetic check at a time on a 16 GB server, two at once on 32 GB, and four on 64 GB. When `WORKER_REPLICAS` or `TELEMETRY_WRITER_REPLICAS` runs more replicas and takes the limits past nine tenths of the memory, `npm start` names the setting to lower. Take the overlay out on a server of 16 GB or more, and `npm start` empties the limits it wrote.

## कम-RAM और स्केल प्रोफ़ाइल

बेस फ़ाइल को बदले बिना सीमित होस्ट या मल्टी-कोर सर्वर के हिसाब से OneUptime का आकार तय करने के लिए `docker-compose.yml` के साथ दो Compose ओवरले फ़ाइलें आती हैं।

### कम-RAM ओवरले (4–8 GB सर्वर)

कंटेनर मेमोरी सीमित करने, PostgreSQL ट्यून करने (`shared_buffers=128MB`, `effective_cache_size=384MB`, `max_connections=100`), Valkey (`VALKEY_MAX_MEMORY=256mb`) और ClickHouse मार्क कैश (`64 MiB` / `32 MiB`) सीमित करने, टेलीमेट्री इंजेशन बंद करने और `global-runner` छोड़ने के लिए `docker-compose.low-ram.yml` जोड़ें:

```ini title="config.env"
ONEUPTIME_COMPOSE_OVERLAY=low-ram
SERVER_PRODUCTS=monitoring-and-status-pages
```

```bash
npm start
```

यह ओवरले `ingress` को 512 MiB तक और उसमें nginx को हर कोर के लिए एक worker के बजाय दो workers तक सीमित रखता है, इसलिए ज़्यादा कोर वाले सर्वर पर उसे ज़्यादा मेमोरी नहीं चाहिए। कोई और संख्या चाहिए तो `config.env` में `NGINX_WORKER_PROCESSES` सेट करें और ऊपर वाला कमांड फिर से चलाएँ: हर worker लगभग 7 MiB लेता है, और चार workers के साथ रिलीज़ 18.3.0 पर `ingress` ने 359 MiB इस्तेमाल किया।

`npm start`, `npm run update` and the other npm scripts add the overlay while `config.env` names it, with a `docker-compose.override.yml` after it when you keep one. `SERVER_PRODUCTS=monitoring-and-status-pages` gives every project the products the overlay is sized for: monitoring, status pages, incidents and on-call. Telemetry ingestion stays off with the overlay, whatever `SERVER_PRODUCTS` says.

Where Docker has less than 8 GB, the installer asks whether to run this profile, and so does `npm start` in a terminal: the answer goes in `config.env`, and `ONEUPTIME_COMPOSE_OVERLAY=none` keeps a no, so neither asks again. To run the full stack, set `ONEUPTIME_COMPOSE_OVERLAY=none`, and `SERVER_PRODUCTS` to the products you want, then run `npm start`. A `config.env` that names the overlay in `COMPOSE_FILE`, as this guide used to say, keeps working.

### स्केल ओवरले और वैकल्पिक प्रोफ़ाइल (16+ GB सर्वर)

PostgreSQL, ClickHouse और Valkey की मेमोरी सीमा बढ़ाने और Docker Compose प्रोफ़ाइल से समर्पित `worker`, `telemetry-writer` और `pgbouncer` लेयर अलग करने के लिए `docker-compose.scale.yml` जोड़ें:

```ini title="config.env"
COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml
COMPOSE_PROFILES=worker,telemetry-writer,pgbouncer
DISABLE_QUEUE_WORKERS=true
TELEMETRY_WRITER_URL=http://telemetry-writer:3002
DATABASE_HOST=pgbouncer
DATABASE_PORT=6432
```

Put these in `config.env`, keeping only the profiles you use and their settings from the table below, then run `npm start`. `npm start` and `npm run update` run Compose with `config.env`, so both keep the overlay and its profiles. `COMPOSE_PROFILES` lists every profile you use: with the bundled ClamAV, `COMPOSE_PROFILES=clamav,worker`. They keep a `docker-compose.override.yml` too: Compose reads it by itself only while `COMPOSE_FILE` is unset, so they add it after the files `COMPOSE_FILE` names.

| प्रोफ़ाइल | यह क्या जोड़ती है | संबंधित `config.env` सेटिंग्स |
| --- | --- | --- |
| `worker` | समर्पित BullMQ क्यू वर्कर (`WORKER_REPLICAS`, डिफ़ॉल्ट `2`)। | `DISABLE_QUEUE_WORKERS=true` सेट करें ताकि `app` केवल API/UI/इंजेशन सँभाले। |
| `telemetry-writer` | निश्चित आकार की ClickHouse फैन-इन राइटर लेयर (`TELEMETRY_WRITER_REPLICAS`, डिफ़ॉल्ट `2`)। | `TELEMETRY_WRITER_URL=http://telemetry-writer:3002` सेट करें। |
| `pgbouncer` | आंतरिक पोर्ट `6432` पर PgBouncer ट्रांज़ैक्शन कनेक्शन पूलर। | `DATABASE_HOST=pgbouncer` और `DATABASE_PORT=6432` सेट करें। |

`npm start` stops before it starts anything while `config.env` hands work to a tier that would not run, and says what to add: `DISABLE_QUEUE_WORKERS=true` with no `worker` service would leave the queues to nobody, so no notification would be sent and no scheduled job run. When a tier runs on another server, such as workers that share this server's Valkey, name it in `config.env`, as in `ONEUPTIME_TIERS_ON_OTHER_HOSTS=worker`.

`worker` कंटेनर केवल क्यू वर्कर शुरू करते हैं (`APP_ROLE=worker`), और `telemetry-writer` कंटेनर केवल टेलीमेट्री एंडपॉइंट (`APP_ROLE=telemetry-writer`): इनमें से कोई भी API, UI या दस्तावेज़ नहीं परोसता, और न ही gRPC पर OTLP या MQTT के लिए सुनता है। किसी एक से API, UI और दस्तावेज़ भी शुरू करवाने के लिए `config.env` में `WORKER_APP_ROLE=all` या `TELEMETRY_WRITER_APP_ROLE=all` सेट करें।

With the overlay, `npm start` sizes each service's memory limit to the server, the heaps of `worker` and `telemetry-writer` included, as the memory limits section above says.

You can also fine-tune datastore limits directly in `config.env` via `POSTGRES_SHARED_BUFFERS`, `POSTGRES_EFFECTIVE_CACHE_SIZE`, `POSTGRES_MAX_CONNECTIONS`, `POSTGRES_WORK_MEM`, `POSTGRES_MAINTENANCE_WORK_MEM`, `POSTGRES_AUTOVACUUM_WORK_MEM`, `POSTGRES_AUTOVACUUM_MAX_WORKERS`, `CLICKHOUSE_MAX_CONCURRENT_QUERIES`, `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO`, `CLICKHOUSE_MARK_CACHE_SIZE`, `CLICKHOUSE_INDEX_MARK_CACHE_SIZE`, and Valkey's memory: under this overlay that is `SCALE_VALKEY_MAX_MEMORY` (`4gb` when empty), not `VALKEY_MAX_MEMORY`.

To keep the overlay and its profiles on through `npm start` and `npm run update`, set them in `config.env`: `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml`, and `COMPOSE_PROFILES` with the profiles you run, such as `worker,pgbouncer`. `config.example.env` lists every setting the overlay reads.

## Put OneUptime's data on its own disk

PostgreSQL, ClickHouse, Valkey and ClamAV keep their data in Docker volumes, under Docker's data root: `/var/lib/docker` unless you moved it. On most cloud servers that is on the small system disk, even when a larger disk is attached for data, so OneUptime fills the system disk and leaves the larger one empty. `npm start` warns when Docker's data root is on a disk under 100 GB while a larger one is mounted, and `npm start` and `npm run doctor` warn when less than a fifth of its disk is free. To see where Docker keeps its data, and how much room that disk has:

```bash
df -h "$(docker info --format '{{.DockerRootDir}}')"
```

These steps move Docker's data root, and OneUptime's data with it, to a disk mounted at `/data`: put your disk's mount point in its place. OneUptime is down from the first step until it starts again, and the copy takes longer the more data there is. If Docker uses the containerd image store, images stay in `/var/lib/containerd`, on the system disk: OneUptime's data moves all the same. On a new server there is nothing to copy: before the first `npm start`, set `data-root` as the third step says, then run `sudo systemctl restart docker`.

:::steps
### Stop OneUptime and Docker

In the `oneuptime` folder:

```bash
npm stop
sudo systemctl stop docker docker.socket
```

### Copy Docker's data to the disk

```bash
sudo mkdir -p /data/docker
sudo rsync -aHAX --numeric-ids /var/lib/docker/ /data/docker/
sudo mv /var/lib/docker /var/lib/docker.old
```

`rsync` keeps each file's owner and permissions: install it first if the server lacks it. The old data root stays, renamed, until OneUptime runs from the new one.

### Point Docker at it

Set `data-root` in `/etc/docker/daemon.json`. If the file is not there, create it with this:

```json title="/etc/docker/daemon.json"
{
  "data-root": "/data/docker"
}
```

If it is, add the `data-root` line inside its braces, with a comma between it and the line before it.

### Start Docker and OneUptime

```bash
sudo systemctl start docker
docker info --format '{{.DockerRootDir}}'
npm start
```

The second command prints `/data/docker`. If Docker or OneUptime does not start, put things back as they were: run `sudo systemctl stop docker docker.socket`, take the `data-root` line out of `/etc/docker/daemon.json`, run `sudo mv /var/lib/docker.old /var/lib/docker` and `sudo systemctl start docker`, then `npm start`.

### Delete the old copy

Once OneUptime shows your monitors, incidents and telemetry as before:

```bash
sudo rm -rf /var/lib/docker.old
```
:::

### Grow the disk

When the disk Docker keeps its data on fills, a cloud server can grow it in place while OneUptime runs. Enlarge the disk in your provider's console, then grow its partition and its file system on the server. To see which they are:

```bash
df -hT "$(docker info --format '{{.DockerRootDir}}')"
lsblk
```

For an ext4 file system on partition 1 of `/dev/nvme0n1`:

```bash
sudo growpart /dev/nvme0n1 1
sudo resize2fs /dev/nvme0n1p1
```

For XFS, grow the file system with `sudo xfs_growfs` and its mount point instead, such as `sudo xfs_growfs /`. A disk with no partitions needs only its file system grown. With LVM, grow the partition, then the physical volume and the logical volume with its file system, such as `sudo pvresize /dev/sda2` and `sudo lvextend -r -l +100%FREE /dev/mapper/rl-root`. `growpart` comes with the `cloud-guest-utils` package (`cloud-utils-growpart` on RHEL-based systems).

## OneUptime अपडेट करें

पहले बैकअप लें, फिर चलाएँ:

```bash
git checkout release
npm run update
```

`npm run update` `config.example.env` की नई सेटिंग्स आपके `config.env` में जोड़ता है (आपके अपने मान बने रहते हैं), नई इमेज लाता है और OneUptime को फिर से शुरू करता है। `npm start` की तरह, यह **OneUptime is up!** के साथ ख़त्म होता है।

दोबारा शुरू होते समय Docker ऐप को रुकने के लिए एक मिनट देता है। ऐप इस समय में चल रहे बैकग्राउंड जॉब पूरे करता है और अपने पास रखा डेटा सहेजता है। जो जॉब उस मिनट के अंत के पास भी चल रहा हो, वह रोक दिया जाता है, और कतार उसे कुछ मिनट बाद फिर से शुरू करती है।

इमेज लाने से पहले `npm run update` जाँचता है कि जिस डिस्क पर Docker अपनी इमेज रखता है, उस पर नई इमेज के लिए जगह है: लगभग उतनी, जितनी अभी चल रही OneUptime इमेज लेती हैं, और उसके ऊपर डेटाबेस के लिए 2 GB। जगह कम हो, तो यह कुछ भी बदलने से पहले रुक जाता है और बताता है कि कितनी जगह खाली करनी है; `ONEUPTIME_SKIP_DISK_CHECK=true npm run update` फिर भी अपडेट करता है। नई रिलीज़ चल जाने के बाद यह पिछली रिलीज़ की वे इमेज हटा देता है जिन्हें कोई कंटेनर इस्तेमाल नहीं करता, ताकि हर अपडेट के साथ डिस्क भरती न जाए। यह केवल OneUptime की इमेज और वे इमेज हटाता है जिन्हें इस इंस्टॉलेशन ने चलाया था, कभी ऐसी इमेज नहीं जिसे कोई कंटेनर इस्तेमाल करता हो, और कभी कोई वॉल्यूम नहीं। उन्हें रखने के लिए `npm run update -- --keep-old-images` चलाएँ, या `config.env` में `ONEUPTIME_KEEP_OLD_IMAGES=true` सेट करें। `npm run cleanup` जब भी आप उसे चलाएँ, उन्हें हटा देता है।

नए मेजर वर्ज़न पर जाने (उदाहरण के लिए 13 से 14) में ज़्यादा काम लग सकता है: शुरू करने से पहले [OneUptime अपग्रेड करना](/docs/installation/upgrading) पढ़ें।

`config.env` में `APP_TAG=release` हमेशा Community Edition की नवीनतम रिलीज़ लाता है। किसी एक वर्ज़न पर रहने के लिए `APP_TAG` को उसके नंबर पर सेट करें, जैसे `14.0.22`। Enterprise Edition के लिए टैग `enterprise-release` और `enterprise-14.0.22` हैं।

To follow the stable channel instead, set `APP_TAG=stable` (`enterprise-stable` for the Enterprise Edition) and run `npm run update`: this folder then follows the `stable` branch, which holds the newest release that has been out for a week with no fix release. [Release channels](/docs/installation/upgrading#release-channels) says more.

To move to one release and stay on it, run `ONEUPTIME_UPDATE_TO=18.3.0 npm run update`: it checks out that release's files and sets `APP_TAG` to it, so the release's images run with its own files. `npm run update` stops before it changes anything when the update would skip a major version, and prints this command for each major version in turn.

A setting still at a default a later release changed on purpose is no value of yours: `npm run update` sets the new default, or says what changed where the new default changes what OneUptime does, as [Settings whose default changed](/docs/installation/upgrading#settings-whose-default-changed) lists. `ONEUPTIME_KEEP_OLD_DEFAULTS` in `config.env` keeps the settings it names.

Before it backs anything up or pulls an image, `npm run update` lists the breaking changes between the release that runs and the one it moves to, with the title each release's notes give them, and at a terminal asks whether to go on, as [Breaking changes between releases](/docs/installation/upgrading#breaking-changes-between-releases) says.

### Move PostgreSQL to a newer major version

A new install runs PostgreSQL 17: `npm start` sets `POSTGRES_VERSION=17` in `config.env` before PostgreSQL first starts. An install whose `config.env` has no `POSTGRES_VERSION`, as every install made before it, runs PostgreSQL 15, which reaches its end of life on 11 November 2027: OneUptime Health warns from six months before that day. PostgreSQL does not start on data another major version made, so a new image is not enough: the data moves with a dump and a restore, which `npm run upgrade-postgres` does. Back up first, then run it in the `oneuptime` folder:

```bash
npm run backup
npm run upgrade-postgres
```

It stops OneUptime, dumps the database with PostgreSQL 15 into the backups folder, starts PostgreSQL 17 on a new volume, `oneuptime_postgres-17`, restores the dump into it and counts the rows of every table on both sides. When they match, it sets `POSTGRES_VERSION=17` and `POSTGRES_VOLUME=postgres-17` in `config.env` and starts OneUptime on PostgreSQL 17. When a step fails, it removes the new volume and starts OneUptime again on PostgreSQL 15 and the `oneuptime_postgres` volume, which hold your data as they did.

- OneUptime is down while it runs, for as long as the dump and the restore take.
- The disk needs room for the dump and for a second copy of the database.
- On a server with no way to Docker Hub, load the `postgres:17` image with `docker load` first.
- With a PostgreSQL of your own (`DATABASE_HOST`), it changes nothing: upgrade yours as its provider describes.
- The standalone quickstart has no `npm run upgrade-postgres`: `compose.quickstart.yml` runs PostgreSQL 15.

The `oneuptime_postgres` volume and the dump stay. Once OneUptime works on PostgreSQL 17, remove the volume with `docker volume rm oneuptime_postgres`. After the move, going back to a release from before `POSTGRES_VERSION`, with `npm run rollback` or `ONEUPTIME_UPDATE_TO`, stops with nothing changed: that release would start PostgreSQL 15 on the old volume, without what was written since.

## OneUptime अनइंस्टॉल करें

OneUptime रोकें और उसके कंटेनर और नेटवर्क हटाएँ:

```bash
npm run down
```

आपका डेटा `oneuptime_postgres` और `oneuptime_clickhouse` वॉल्यूम में बना रहता है, और `oneuptime` फ़ोल्डर में `config.env` और आपके बैकअप रहते हैं। डेटा भी मिटाने के लिए:

```bash
sh Scripts/Install/WithConfig.sh docker compose down --volumes --remove-orphans
```

फिर `oneuptime` फ़ोल्डर मिटा दें।

> [!CAUTION]
> `--volumes` हर मॉनिटर, घटना, उपयोगकर्ता और सारी टेलीमेट्री हमेशा के लिए मिटा देता है। अगर इनमें से किसी की ज़रूरत पड़ सकती है, तो पहले बैकअप लें।

After `npm run upgrade-postgres`, PostgreSQL's data is in the `oneuptime_postgres-17` volume, and `oneuptime_postgres` keeps the data from before the move until you remove it.

## स्टैंडअलोन त्वरित शुरुआत चलाना

ये चरण [स्टैंडअलोन त्वरित शुरुआत](#स्टैंडअलोन-त्वरित-शुरुआत-न-क्लोन-न-nodejs) के लिए हैं। इन्हें उस फ़ोल्डर में चलाएँ जिसमें `compose.quickstart.yml` है। इसे रोकने के लिए `docker compose -f compose.quickstart.yml down` चलाएँ: इसका डेटा इसके वॉल्यूम में रहता है, जब तक आप `--volumes` न जोड़ें, जो उसे हमेशा के लिए मिटा देता है।

### त्वरित शुरुआत अपडेट करें

पहले बैकअप लें। फिर दोनों फ़ाइलें उसी फ़ोल्डर में फिर से डाउनलोड करें, जहाँ आपकी `.env` रहती है, नई इमेज लाएँ और उन्हें शुरू करें:

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml pull
docker compose -f compose.quickstart.yml up -d
```

फ़ाइल हर बार डाउनलोड करें: उसमें हर रिलीज़ की सेटिंग्स और उनके डिफ़ॉल्ट होते हैं, जिनकी नई इमेज को ज़रूरत है। नए मेजर वर्ज़न पर जाने से पहले [अपग्रेड करना](/docs/installation/upgrading) पढ़ें।

### त्वरित शुरुआत का बैकअप लें

PostgreSQL में वह सब है जो आप कॉन्फ़िगर करते हैं। त्वरित शुरुआत उसकी कुंजियाँ अपने `server-secrets` और `agent-secrets` वॉल्यूम में रखती है: `ENCRYPTION_SECRET`, जो OneUptime के सहेजे गए पासवर्ड एन्क्रिप्ट करता है, जैसे आपके SMTP सर्वर का, डेटाबेस का पासवर्ड और प्रोब की कुंजी। डेटाबेस और कुंजियों का बैकअप एक साथ लें, अपनी `.env` के साथ:

```bash
docker compose -f compose.quickstart.yml exec -T postgres sh -c 'pg_dump -Fc -U "$POSTGRES_USER" "$POSTGRES_DB"' > oneuptime.dump
docker compose -f compose.quickstart.yml run --rm -T init-secrets tar -C /run -cf - oneuptime-secrets oneuptime-agent-secrets > oneuptime-secrets.tar
```

जिसके पास `oneuptime-secrets.tar` है, वह डंप की सामग्री पढ़ सकता है: दोनों को सर्वर से बाहर ऐसी जगह रखें जहाँ केवल आप उन्हें पढ़ सकें। ClickHouse की टेलीमेट्री इनमें नहीं है। हर दिन बैकअप लें, उदाहरण के लिए cron से, फिर Admin Dashboard में सर्वर सेटअप के अंतर्गत **इस सर्वर का बैकअप होता है** की पुष्टि करें।

### त्वरित शुरुआत रीस्टोर करें

ऐसी त्वरित शुरुआत में रीस्टोर करें जो कभी शुरू नहीं हुई: किसी दूसरे सर्वर के फ़ोल्डर में, या इसी सर्वर पर किसी दूसरे नाम के फ़ोल्डर में, क्योंकि Docker Compose वॉल्यूम के नाम फ़ोल्डर के नाम पर रखता है। [स्टैंडअलोन त्वरित शुरुआत](#स्टैंडअलोन-त्वरित-शुरुआत-न-क्लोन-न-nodejs) की तरह दोनों फ़ाइलें वहाँ रखें, साथ में अपनी `.env`, `oneuptime.dump` और `oneuptime-secrets.tar` भी, फिर चलाएँ:

```bash
docker compose -f compose.quickstart.yml run --rm -T init-secrets tar -C /run -xf - < oneuptime-secrets.tar
docker compose -f compose.quickstart.yml up -d postgres
docker compose -f compose.quickstart.yml exec -T postgres sh -c 'until pg_isready -q -h 127.0.0.1; do sleep 1; done; pg_restore -U "$POSTGRES_USER" -d "$POSTGRES_DB" --no-owner --no-acl --exit-on-error' < oneuptime.dump
docker compose -f compose.quickstart.yml up -d
```

कुंजियाँ PostgreSQL बनने से पहले वापस आ जाती हैं, इसलिए वह पुराने डेटाबेस पासवर्ड के साथ बनता है, और OneUptime वह पढ़ पाता है जो पुराने सर्वर ने एन्क्रिप्ट किया था, आपका SMTP पासवर्ड भी। बैकअप OneUptime के उसी वर्ज़न पर रीस्टोर होता है जिसने उसे बनाया, या किसी नए वर्ज़न पर। जो त्वरित शुरुआत पहले शुरू हो चुकी है, उसमें रीस्टोर करने के लिए पहले `docker compose -f compose.quickstart.yml down --volumes` से उसका डेटा मिटाएँ।

## अपना इंस्टॉलेशन जाँचें

जब कुछ काम न करे, तो `oneuptime` फ़ोल्डर में doctor चलाएँ:

```bash
npm run doctor
```

यह बताता है कि क्या गड़बड़ है, सबसे गंभीर पहले, हर पंक्ति के साथ सटीक सुधार, और आख़िर में **Everything looks right.** या ठीक करने लायक बातों की गिनती लिखता है। यह हर कंटेनर जाँचता है और जो नहीं चल रहा उसके लॉग की आख़िरी पंक्तियाँ दिखाता है, साथ ही `config.env`, क्या `HOST` इस सर्वर तक पहुँचता है और क्या उसके आगे लगा प्रॉक्सी होस्ट नाम और `X-Forwarded-Proto` आगे भेजता है, `PROVISION_SSL` चालू होने पर प्रमाणपत्र, और खाली डिस्क जगह भी जाँचता है। यह OneUptime से भी पूछता है कि वह अपने बारे में क्या देखता है: PostgreSQL, ClickHouse और Valkey, माइग्रेशन, क्यू, वर्शन, और सर्वर के सेटअप चरण, जैसे ईमेल और प्रोब। • से चिह्नित पंक्तियाँ जानने लायक हैं, पर कोई गड़बड़ी नहीं, और गिनी नहीं जातीं: इस सर्वर पर कौन-से प्रोडक्ट बंद हैं और यह कहाँ तय किया गया। `SERVER_PRODUCTS` में ऐसा नाम जिसे OneUptime नहीं पहचानता, ! से चिह्नित होता है ताकि आप उसे देख लें। `npm start` भी इन्हीं जाँचों के साथ ख़त्म होता है और सिर्फ़ वही बताता है जिस पर ध्यान देना है। The doctor also warns when Docker does not start at boot, so OneUptime would not come back after a reboot, and marks with • a server where it cannot tell.

When a start fails, because Docker Compose could not start a container or OneUptime did not answer in time, `npm start` runs the doctor before it stops: the last thing on screen is what is wrong, with the fix. It still ends with an error, so a script that runs `npm start` stops too. `npm run update` ends with `npm start`, so the same goes for an update.

When OneUptime is not ready, the doctor asks the app what it sees of itself from inside its container, so the answer does not depend on the ingress. When the app is not running, it checks each database from its own container instead: whether PostgreSQL accepts the `DATABASE_PASSWORD` in `config.env`, and if not why, whether Valkey answers and how full it is, and whether ClickHouse answers.

Free disk is checked where Docker keeps its images and, from inside each database's container, on the disk its volume is on, so a volume on another disk and Docker Desktop's virtual machine are checked too. When a disk is nearly full, the fix is `npm run cleanup`, which removes the images of earlier OneUptime releases that no container uses, and never a volume.

हर सेवा की हाल की त्रुटियाँ भी, सेवा के नाम के साथ, देखने के लिए:

```bash
npm run doctor -- --logs
```

It shows the errors of the last hour, each with its time. To read further back, add how far, such as `--since 6h` or `--since 2d`, or a date, such as `--since 2026-12-01`. An error message in OneUptime that gives a reference names the command that finds it, with the reference filled in. It prints each line that names the reference, with the lines its service logged just before and after, from the last 24 hours unless `--since` says otherwise:

```bash
npm run doctor -- --logs --reference 1a2b3c4d
```

To let the doctor make the fixes it safely can, run it with `--fix`:

```bash
npm run doctor -- --fix
```

It first fixes `config.env` as `npm start` would: a key or datastore password still at the placeholder from `config.example.env` gets a random value of its own. It keeps the old file as `config.env.bak-<date>-<time>` and writes the new one whole or not at all, so a full disk never leaves it half written. After its checks it names each other fix it can make, with its command, and makes it only when you answer yes:

- start a service that stopped, or has no container;
- recreate the services that use a value it changed in `config.env`;
- point the bundled probes at the ingress, when they call a port it is not published on;
- when a disk is nearly full, remove the images of earlier OneUptime versions that no container uses.

In a script, `npm run doctor -- --fix --yes` makes them all without asking. `--fix` never changes `DATABASE_PASSWORD`, `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, `HOST`, `PROVISION_SSL` or `SERVER_PRODUCTS`, never removes a volume or any data, never runs, skips or undoes a migration, never moves OneUptime to an older version, and never switches to or from the low-RAM override. For those it says what to do.

जब ✗ से चिह्नित किसी चीज़ को ठीक करना हो, तो यह कोड `1` के साथ ख़त्म होता है, ताकि कोई स्क्रिप्ट इसे चला सके। Admin Dashboard **OneUptime स्वास्थ्य** के सबसे ऊपर दिखाता है कि OneUptime अपने बारे में क्या देखता है, और Kubernetes पर `HelmChart/Public/diagnose.sh` इसे छापता है, फिर लोग जो पता खोलते हैं उसे और उसके प्रमाणपत्र को भी जाँचता है।

OneUptime's background jobs check what it sees of itself every 5 minutes, and keep what they find for 90 days. **OneUptime स्वास्थ्य** shows the last check, with since when each problem has been there and what cleared in the last 24 hours, and its History page shows the last 30 days: when each problem began, when it cleared, and each day's share of checks that found nothing to fix. The History also shows what changed on the server: each `app` or `worker` process that started, with the version it runs, each version change, each migration run, and each save of the server settings, with the names of the settings and who saved them, never their values. A problem that began within 2 hours after a version change, a settings change or a migration run is shown with it. If the last check is more than 15 minutes old, both pages say so: check that the `app` service, or the `worker` service of the scale overlay, is running. Re-check on the page, `npm run doctor` and `diagnose.sh` always check right away.

शुरू होते समय ऐप दोबारा शुरू होने के बजाय PostgreSQL, Valkey और ClickHouse का तब तक इंतज़ार करता है जब तक हर एक जवाब न दे। हर बार दोबारा कोशिश करते समय वह अपने लॉग में बताता है कि वह किसका इंतज़ार कर रहा है, क्यों, और क्या जाँचना है। doctor भी यही कारण दिखाता है:

```text
Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 20 s.
```

पंक्ति में बताई गई चीज़ ठीक करें, फिर `npm start` चलाएँ। अगर आप चाहते हैं कि ऐप इसके बजाय कुछ समय बाद रुक जाए, तो `config.env` में `DATASTORE_BOOT_WAIT_TIMEOUT_MS` को मिलीसेकंड में उतने समय पर सेट करें।

ऐसी त्रुटि जिसे ऐप का कोड नहीं पकड़ता, ऐप को रोक देती है, और Docker उसे फिर से शुरू करता है: ऐप नहीं जान सकता कि त्रुटि ने क्या अधूरा छोड़ा। रुकने से पहले ऐप 10 सेकंड तक लेकर वह पूरा करता है जो वह कर सकता है। तब उसके लॉग में एक लाइन होती है जो `Uncaught exception` से शुरू होती है और बताती है कि त्रुटि कोड में कहाँ हुई। `npm run doctor -- --logs` उसे दिखाता है। ऐसी त्रुटि के बाद भी ऐप को चलता रखने के लिए `config.env` में `EXIT_ON_UNCAUGHT_EXCEPTION=false` सेट करें।

### Read it from a script

For a script, a scheduled check or a support ticket, the doctor prints its run as one JSON document, and exits with the code it exits with without it:

```bash
npm run --silent doctor -- --json
```

`--silent` keeps npm's own first lines out of the output. The document follows `Scripts/Install/DoctorReport.schema.json` in the `oneuptime` folder:

| Field | What it holds |
| --- | --- |
| `schemaVersion` | `1`. |
| `tool` | `npm-run-doctor`, `diagnose-sh` for `diagnose.sh` on Kubernetes, or `quickstart-doctor` for the standalone quickstart's doctor. |
| `version` | The version OneUptime said it runs, or `null` when it did not answer. |
| `checkedAt` | When the doctor ran, in UTC. |
| `target` | What it checked: `kind` (`docker-compose`, `docker-compose-quickstart` or `kubernetes`), with the folder and `HOST`, or the context, namespace, release and host. |
| `findings` | Each finding: its `id`, its `level` (`fix`, `warn`, `note` or `ok`), its `source` (`server` for what OneUptime found of itself, `host` for the doctor's own checks), its `component`, its `title`, its `fix` (or `null`) and its `details`. |
| `skipped` | Each check that could not run, with why: its `id`, `source`, `component`, `title` and `fix`. |
| `summary` | The line the doctor ends with. |
| `exitCode` | `0`, `1` or `2`: the code it exits with. |

Each finding's `id`, such as `disk-low` or `setup-email`, stays the same from version to version, whatever its words say, so match on it, never on `title`. OneUptime's own findings keep the id OneUptime gives them. While `schemaVersion` is `1`, fields and ids may be added, and none is renamed or removed.

For a cron job that should mail only when something is wrong:

```bash
npm run --silent doctor -- --quiet
```

It prints nothing when all is well, and otherwise what needs attention, worst first, each with its fix. `--fix` does not run with `--json` or `--quiet`, as it asks before each fix. On Kubernetes, `diagnose.sh --json` and `diagnose.sh --quiet` do the same, and on the standalone quickstart its doctor does, with `-T` so Docker Compose gives it no terminal: `docker compose -f compose.quickstart.yml run --rm -T doctor --json`.

## Watch OneUptime from outside

OneUptime tells its master admins when its email, its probes or its databases fail, but it tells them from inside. When the server stops, or PostgreSQL, Valkey or the background workers do, nothing inside it can tell anyone. So watch it from somewhere else too: from OneUptime Cloud, from a second OneUptime, or from any uptime service.

### Send a heartbeat

A heartbeat is a request OneUptime sends every minute while it is well: PostgreSQL, ClickHouse and Valkey answer, and a server takes its background jobs. When any of them stops, so do the requests, and whoever watches them is told.

1. On OneUptime Cloud or another OneUptime, [create an Incoming Request monitor](/docs/monitor/incoming-request-monitor#creating-an-incoming-request-monitor) that goes offline when no request comes in, as in [Alert when pings stop](/docs/monitor/incoming-request-monitor#mark-as-offline-if-no-heartbeat-in-10-minutes-a-dead-mans-switch). Copy its heartbeat URL.
2. Put the URL in `config.env`:

   ```bash title="config.env"
   SELF_HEARTBEAT_URL=https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
   ```

3. Run `npm start`.

On the standalone quickstart, put the same line in the `.env` file beside `compose.quickstart.yml`, and run `docker compose -f compose.quickstart.yml up -d` again.

Each request is a POST of the OneUptime version the server runs, and nothing else. The top of **OneUptime Health** in the Admin Dashboard shows when the last one was sent and what the URL answered. With `SELF_HEARTBEAT_URL` empty, OneUptime sends none.

The requests carry no secret header, so create the monitor in a project that does not [require a secret on every request](/docs/monitor/incoming-request-monitor#require-a-secret-on-every-request): one that does answers them `401`.

### Check its address

`https://<HOST>/status/health` answers `200` while nothing on **OneUptime Health** needs fixing, and `503` while something does, or while OneUptime cannot tell. It needs no sign-in, so it says no more than `ok`, `degraded` or `unknown`. Point an HTTP monitor at it. To watch one part at a time:

| Address | Answers `200` while |
| --- | --- |
| `/status/health` | Nothing on **OneUptime Health** needs fixing. |
| `/status/ready` | The app is ready, and reaches PostgreSQL and Valkey. |
| `/status/database` | PostgreSQL answers. |
| `/status/global-cache` | Valkey answers. |
| `/status/analytics-database` | ClickHouse answers. |

An address answers only while the server does: when the whole server is down, only the heartbeat's silence says so. Use both.

OneUptime's background jobs check what it sees of itself every 5 minutes, and keep what they find for 90 days. **OneUptime Health** shows the last check, with since when each problem has been there and what cleared in the last 24 hours, and its History page shows the last 30 days: when each problem began, when it cleared, and each day's share of checks that found nothing to fix. The History also shows what changed on the server: each `app` or `worker` process that started, with the version it runs, each version change, each migration run, and each save of the server settings, with the names of the settings and who saved them, never their values. A problem that began within 2 hours after a version change, a settings change or a migration run is shown with it. If the last check is more than 15 minutes old, both pages say so: check that the `app` service, or the `worker` service of the scale overlay, is running. Re-check on the page, `npm run doctor` and `diagnose.sh` always check right away.

As it starts, the app waits for PostgreSQL, Valkey and ClickHouse until each one answers, instead of restarting. Each time it tries again, its log says which one it waits for, why, and what to check. The doctor shows the same cause:

```text
Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 20 s.
```

Fix what the line names, then run `npm start`. To have the app stop after a time instead, set `DATASTORE_BOOT_WAIT_TIMEOUT_MS` in `config.env` to that time in milliseconds.

An error that the app's code does not catch stops the app, and Docker starts it again: the app cannot know what the error left half done. Before it stops, it takes up to 10 seconds to finish what it can. Its log then has a line that starts with `Uncaught exception` and says where in the code the error happened. `npm run doctor -- --logs` shows it. To keep the app running after such an error instead, set `EXIT_ON_UNCAUGHT_EXCEPTION=false` in `config.env`.

## समस्या निवारण

`npm run doctor` से शुरू करें: यह नीचे की ज़्यादातर समस्याएँ उनके सुधार के साथ बताता है।

:::details npm start, OneUptime शुरू करने से पहले रुक जाता है
`npm start` पहले सर्वर जाँचता है और हर उस चीज़ पर रुक जाता है जो OneUptime को काम करने से रोकेगी: Docker या उसका Compose प्लगइन नहीं है, Docker चल नहीं रहा या आपका यूज़र उस तक नहीं पहुँच सकता, कोई दूसरा प्रोग्राम कोई पोर्ट पकड़े हुए है, या `HOST` ऐसा पता है जिसे कोई ब्राउज़र नहीं खोल सकता। ✗ से चिह्नित हर लाइन बताती है कि क्या बदलना है। उसे ठीक करें, फिर `npm start` दोबारा चलाएँ। अगर कोई जाँच आपके सर्वर के बारे में ग़लत है, तो जाँचों के बिना शुरू करें:

```bash
ONEUPTIME_SKIP_PREFLIGHT=true npm start
```
:::

:::details npm start चलाने पर Docker "permission denied" कहता है
आपका उपयोगकर्ता Docker डेमन तक नहीं पहुँच पाता। उसे `docker` समूह में जोड़ें, फिर साइन आउट करके दोबारा साइन इन करें:

```bash
sudo usermod -aG docker $USER
```
:::

:::details पोर्ट 80 या 443 के इस्तेमाल में होने से ingress शुरू नहीं हो पाता
सर्वर पर कोई दूसरा प्रोग्राम, अक्सर कोई वेब सर्वर, पोर्ट पकड़े हुए है। `npm start` कुछ भी शुरू करने से पहले पोर्ट जाँचता है, और जब पोर्ट पकड़ने वाला कंटेनर Docker चलाता है तो उसका नाम बताता है। उस प्रोग्राम को रोकें, या ingress को दूसरे पोर्ट पर ले जाएँ और प्रोग्राम को OneUptime के आगे लगाएँ, जैसा [अपनी ख़ुद की रिवर्स प्रॉक्सी इस्तेमाल करें](#अपनी-ख़ुद-की-रिवर्स-प्रॉक्सी-इस्तेमाल-करें) में बताया गया है।
:::

:::details npm start "Maximum retries reached" के साथ ख़त्म होता है
`npm start` runs the doctor when it ends this way, and prints what it finds below the message: the service that is not ready, the last lines of its log, and the fix. To run it again, in the `oneuptime` folder:

```bash
npm run doctor
```

`npm start` के आख़िर की जाँच OneUptime के जवाब देने से पहले हार मान गई। पहली शुरुआत में, जब इमेज डाउनलोड होती हैं और डेटाबेस बनते हैं, जाँच के इंतज़ार से ज़्यादा समय लग सकता है। देखें कि क्या चल रहा है और लॉग पढ़ें:

```bash
npm run ps
npm run logs
```

हर कंटेनर चलने लगे तो `npm run status-check` से जाँच फिर से चलाएँ। यह ingress को वहीं जाँचती है जहाँ `ONEUPTIME_HTTP_PORT` उसे प्रकाशित करता है, पते और पोर्ट समेत, जैसे `127.0.0.1:8080`, और होस्टनेम `localhost` के साथ, जैसे सर्वर पर कोई ब्राउज़र करता। `PROVISION_SSL=true` होने पर यह `HOST` को HTTPS पर भी जाँचती है, वहीं जहाँ `STATUS_PAGE_HTTPS_PORT` ingress को प्रकाशित करता है।
:::

:::details ब्राउज़र "इस पते के लिए OneUptime सेट अप नहीं है" दिखाता है
आपने OneUptime को उसके `HOST` से अलग किसी पते पर खोला, जैसे सर्वर का IP पता, जबकि `HOST` अब भी `localhost` है। पेज आपके खोले गए पते के लिए `HOST` लाइन दिखाता है, और उसे कॉपी करने का बटन भी: वह लाइन `config.env` में डालें, फिर `npm start` चलाएँ। अगर आपने `HOST` वाला पता खोला और पेज कहता है कि आपकी प्रॉक्सी ने उसे आगे नहीं भेजा, तो प्रॉक्सी को वही होस्टनेम आगे भेजने के लिए सेट करें जो ब्राउज़र ने माँगा था: Caddy ऐसा डिफ़ॉल्ट रूप से करता है, Nginx `proxy_set_header Host $host;` से और Apache `ProxyPreserveHost On` से।
:::

:::details कुछ पेज लोड होते हैं, लेकिन लाइव अपडेट या अपलोड विफल होते हैं
OneUptime को `HOST` वाले पते पर खोलें। ingress अनुरोधों को होस्टनेम के हिसाब से भेजता है: पूरा ऐप्लिकेशन सिर्फ़ `HOST` और `localhost` से मिलता है, और कोई भी दूसरा नाम, जैसे सर्वर का IP पता, स्थिति पृष्ठ का डोमेन माना जाता है। `HOST` को उस नाम पर सेट करें जो लोग इस्तेमाल करते हैं, फिर `npm start` चलाएँ।
:::

:::details साइन अप या साइन इन "Page not found" के साथ विफल होता है
साइन-अप पेज लोड होता है, लेकिन साइन अप `Page not found - /identity/signup` और साइन इन `Page not found - /identity/login` के साथ विफल होता है। अनुरोध OneUptime तक `HOST` के अलावा किसी दूसरे होस्टनेम से पहुँचा, इसलिए ingress ने उसे किसी स्थिति पृष्ठ के अपने डोमेन की तरह भेजा, जहाँ OneUptime का अपना साइन अप और साइन इन नहीं मिलता। इन दोनों बातों की जाँच करें:

- `HOST` वही पता है जो लोग खोलते हैं, और अगर वे कोई पोर्ट इस्तेमाल करते हैं तो उसके साथ, जैसे `oneuptime.example.com:8080`। इसे बदलने के बाद `npm start` चलाएँ।
- OneUptime के आगे लगी प्रॉक्सी वही होस्टनेम आगे भेजती है जो ब्राउज़र ने माँगा था। Caddy ऐसा डिफ़ॉल्ट रूप से करता है, Nginx `proxy_set_header Host $host;` से, जैसा [अपनी ख़ुद की रिवर्स प्रॉक्सी इस्तेमाल करें](#अपनी-ख़ुद-की-रिवर्स-प्रॉक्सी-इस्तेमाल-करें) में है, और Apache `ProxyPreserveHost On` से।
:::

:::details PROVISION_SSL सेट करने के बाद ब्राउज़र सर्टिफ़िकेट के बारे में चेतावनी देता है
जब तक Let's Encrypt सर्टिफ़िकेट जारी नहीं करता, ingress एक अस्थायी सेल्फ़-साइन्ड सर्टिफ़िकेट देता है। अगर चेतावनी कुछ मिनट से ज़्यादा रहे, तो जाँचें कि:

- `HOST` एक डोमेन नाम है, IP पता या `localhost` नहीं।
- डोमेन का DNS रिकॉर्ड इस सर्वर की ओर इशारा करता है।
- पोर्ट 80 इंटरनेट से पहुँच योग्य है, ताकि Let's Encrypt डोमेन सत्यापित कर सके।

जब कोई ऑर्डर विफल होता है, तो ऐप `CoreSSL:EnsurePrimaryHostCertificate` से शुरू होने वाली एक त्रुटि लॉग करता है, जिसके बाद वजह होती है:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
```
:::

:::details ingress का पोर्ट बदलने के बाद साथ आने वाला प्रोब डिस्कनेक्टेड दिखाता है
Admin Dashboard प्रोब को **सेटिंग्स > सभी प्रोजेक्ट के साथ साझा > वैश्विक प्रोब** के तहत दिखाता है। यह OneUptime तक `GLOBAL_PROBE_1_ONEUPTIME_URL` पर पहुँचता है, जो डिफ़ॉल्ट रूप से `http://localhost` (पोर्ट 80) है। जब तक यह `localhost` की ओर इशारा करता है, `npm start` इसे ingress के पोर्ट पर ले जाता है। अगर आपने इसे किसी दूसरे पते पर सेट किया है, या OneUptime को Docker CLI से शुरू किया है, तो इसे ingress के नए पोर्ट पर सेट करें, उदाहरण के लिए `http://localhost:8080`, और OneUptime को फिर से शुरू करें।
:::

:::details You need one service's DEBUG lines
In the Admin Dashboard, open **OneUptime स्वास्थ्य > डायग्नोस्टिक लॉग** and raise the log level of one service: the app, the worker, the telemetry writer, the global probes or the global Runner. Choose a level and for how long: 15 minutes, 1 hour or 4 hours. Nothing restarts, so what you are debugging stays as it is. The app, the worker and the telemetry writer log at that level within 10 seconds; the bundled probes and the global Runner do from their next check-in, within a minute. Each goes back to `LOG_LEVEL` by itself when the time is up, or when you choose **Back to LOG_LEVEL now**. **इंस्टेंस लॉग** records who raised which level, and when it went back. DEBUG lines can hold sensitive data, so raise the level only as long as you need it.

To keep one service at a level of its own, set its variable in `config.env` and run `npm start`: `APP_LOG_LEVEL`, `GLOBAL_PROBE_1_LOG_LEVEL`, `GLOBAL_PROBE_2_LOG_LEVEL` or `GLOBAL_RUNNER_LOG_LEVEL`, and with `docker-compose.scale.yml`, `WORKER_LOG_LEVEL` and `TELEMETRY_WRITER_LOG_LEVEL`. Empty, each follows `LOG_LEVEL`.
:::

:::details An error message gives a reference
The reference, such as `1a2b3c4d`, is the start of the id of the request that failed, and OneUptime's answer to that request names the whole id in its `X-Request-Id` header. The ingress and the app both write the id on their lines of the request: the ingress at the end of its access line, as `req=` and the id, and the app after the time and level of each line it writes while answering, as `[ref 1a2b3c4d]`. The app writes an error with its stack, on a line of its own that names the reference, so a search of both logs for the reference shows what failed and where:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app ingress | grep -i -A 20 1a2b3c4d
```

With `LOG_FORMAT=json`, each of the app's lines holds the reference in its `reference` field, and the whole id in `requestId`.

A proxy in front of OneUptime can send an id of its own in `X-Request-Id`, so that its logs name the same request. OneUptime keeps an id that starts with eight hexadecimal digits and goes on with up to 120 letters, digits, dots, dashes, underscores or colons, such as a UUID, and replaces any other id with one of its own.
:::

## अगले कदम

:::cards
- [सर्वर का सेटअप पूरा करें](/docs/installation/self-hosting-guide#सर्वर-का-सेटअप-पूरा-करें): ईमेल, फिर SMS और कॉल, हर एक के साथ एक टेस्ट।
- [त्वरित शुरुआत](/docs/introduction/quickstart): आपका पहला मॉनिटर, पहली ऑन-कॉल नीति और पहला स्थिति पृष्ठ।
- [OneUptime अपग्रेड करना](/docs/installation/upgrading): हर मेजर वर्ज़न आपसे क्या माँगता है।
- [सेल्फ़-होस्टेड आर्किटेक्चर](/docs/self-hosted/architecture): कंपोनेंट आपस में कैसे जुड़ते हैं।
:::
