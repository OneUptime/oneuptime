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

नया इंस्टॉल `postgres:17` चलाता है: PostgreSQL के पहली बार शुरू होने से पहले `npm start` `config.env` में `POSTGRES_VERSION=17` सेट करता है। जिस इंस्टॉल की `config.env` में `POSTGRES_VERSION` नहीं है, वह `postgres:15` चलाता है, जब तक `npm run upgrade-postgres` उसे PostgreSQL 17 और `postgres-17` वॉल्यूम पर नहीं ले जाता, जैसा [PostgreSQL को नए मेजर संस्करण पर ले जाएँ](#postgresql-को-नए-मेजर-संस्करण-पर-ले-जाएँ) में बताया गया है। स्टैंडअलोन त्वरित शुरुआत `postgres:15` चलाती है।

> [!NOTE]
> `valkey` सेवा [Valkey](https://valkey.io) चलाती है, जो Redis 7.2 का BSD लाइसेंस वाला फ़ोर्क है, और `config.env` की `VALKEY_*` सेटिंग्स से कॉन्फ़िगर होती है। Redis प्रोटोकॉल वाला कोई भी सर्वर काम करता है — चाहें तो `VALKEY_HOST` को किसी मैनेज्ड Redis की ओर करें। 13.0.0 तक इन सेटिंग्स के नाम `REDIS_*` थे; पुराने नाम अब भी पढ़े जाते हैं, कंटेनर अब भी होस्टनेम `redis` पर जवाब देता है, और `npm run update` उन्हें दोबारा नहीं लिखता, इसलिए पुराने `config.env` में बदलाव की ज़रूरत नहीं है।

बड़े पैमाने के प्रोडक्शन के लिए, या जब आपको हाई अवेलेबिलिटी चाहिए, इसके बजाय Kubernetes पर [Helm चार्ट](https://artifacthub.io/packages/helm/oneuptime/oneuptime) इस्तेमाल करें: Docker Compose एक सर्वर पर हर सेवा की एक ही कॉपी चलाता है। किसी इंस्टॉलेशन को उसके डेटा और उसकी कुंजियों के साथ दूसरी जगह ले जाने के लिए [OneUptime को स्थानांतरित करें](/docs/installation/move) देखें।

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

Docker, OneUptime के डेटाबेस अपने डेटा रूट `/var/lib/docker` के नीचे, सिस्टम डिस्क पर रखता है, जब तक आप उसे कहीं और न ले जाएँ। जब सर्वर की बड़ी डिस्क कोई दूसरी हो, तो पहली बार शुरू करने से पहले [OneUptime का डेटा उसकी अपनी डिस्क पर रखें](#oneuptime-का-डेटा-उसकी-अपनी-डिस्क-पर-रखें) देखें।

आपको ये भी चाहिए:

- **Docker**, **Docker Compose v2** प्लगइन (`docker compose` कमांड) के साथ।
- **Git**, OneUptime लाने के लिए।
- **Node.js और npm**, जो Docker Compose को लपेटने वाली `npm start` और `npm run update` स्क्रिप्ट चलाते हैं।
- **Ports 80, 443 and 4317** free on the server. The table below lists every port OneUptime uses on the host.

| होस्ट पोर्ट | किसके द्वारा इस्तेमाल | सेटिंग | किस काम का |
| --- | --- | --- | --- |
| 80 | `ingress` | `ONEUPTIME_HTTP_PORT` | डैशबोर्ड, API, टेलीमेट्री इनजेस्ट और Let's Encrypt सत्यापन। |
| 443 | `ingress` | `STATUS_PAGE_HTTPS_PORT` | जब OneUptime सर्टिफ़िकेट संभालता है तब आपके इंस्टेंस के लिए HTTPS, और कस्टम डोमेन पर स्थिति पृष्ठ और डैशबोर्ड के लिए। |
| 4317 | `ingress` | `ONEUPTIME_OTLP_GRPC_PORT` | OTLP over gRPC without TLS, from OpenTelemetry exporters and from your own proxy. Leave the setting empty to close it. See [Send OTLP over gRPC](#send-otlp-over-grpc). |
| 5400 | `postgres` | `DATABASE_PUBLISHED_PORT` | `npm run backup` और `restore.sh` को सर्वर से ही PostgreSQL तक पहुँचने देता है। यह सिर्फ़ `127.0.0.1` पर प्रकाशित है। |
| 3874 | `probe-1` | `GLOBAL_PROBE_1_PORT` | प्रोब का अपना सर्वर। सर्वर के बाहर किसी को इसकी ज़रूरत नहीं। |
| 5140, UDP and TCP | `probe-1` | `GLOBAL_PROBE_1_SYSLOG_RECEIVER_PORT` | Syslog from your network devices. See [Network Events](/docs/monitor/network-events). |
| 2055, 4739 and 6343, UDP | `probe-1` | `GLOBAL_PROBE_1_NETFLOW_RECEIVER_PORT`, `GLOBAL_PROBE_1_IPFIX_RECEIVER_PORT`, `GLOBAL_PROBE_1_SFLOW_RECEIVER_PORT` | NetFlow, IPFIX and sFlow from your network devices. See [Network Traffic](/docs/monitor/network-traffic). |
| 162, UDP | `probe-1` | `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_PORT` | SNMP traps. The probe has no privilege for a port below 1024, so on most servers it cannot open this one: set a port above 1024, such as `1162`, and send your devices' traps there. See [Network Device Monitor](/docs/monitor/network-device-monitor). |

`probe-1` uses the host's network, so it listens for syslog, flow records and SNMP traps on every address of the server. Let only your network devices reach those ports through your firewall. To close a receiver, set its setting to `false` in `config.env` and run `npm start`: `GLOBAL_PROBE_1_SYSLOG_RECEIVER_ENABLED`, `GLOBAL_PROBE_1_NETFLOW_RECEIVER_ENABLED` (all three flow ports) or `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_ENABLED`. A flow port set to `0` closes that port alone. The low-RAM overlay, `docker-compose.low-ram.yml`, keeps the syslog receiver and the flow collector off.

These ports do not have to be free. When another program holds one, that receiver stays off and the rest of OneUptime runs. The probe's log says which port it could not open, and `npm run doctor` names the setting that moves it.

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

systemd वाले सर्वर पर इंस्टॉलर Docker को हर बूट पर शुरू होने के लिए भी सेट करता है (`systemctl enable docker`), ताकि रीबूट के बाद OneUptime फिर से चालू हो जाए।

प्रोडक्शन में OneUptime इसी तरह चलाएँ: इंस्टॉलर नीचे दिया गया [पूर्ण रिपॉज़िटरी इंस्टॉल](#पूर्ण-रिपॉज़िटरी-इंस्टॉल) सेट करता है, जिसे `npm run update`, `npm run backup`, `npm run restore` और `npm run doctor` चलता रखते हैं। [स्टैंडअलोन त्वरित शुरुआत](#स्टैंडअलोन-त्वरित-शुरुआत-न-क्लोन-न-nodejs) OneUptime को आज़माने के लिए है।

### स्टैंडअलोन त्वरित शुरुआत (न क्लोन, न Node.js)

त्वरित शुरुआत OneUptime को एक ही फ़ाइल से चलाती है, उसे आज़माने के लिए: जिस सर्वर पर आप निर्भर हैं, उसके लिए ऊपर दिया गया इंस्टॉलर इस्तेमाल करें। त्वरित शुरुआत में पूर्ण इंस्टॉल का कोई भी टूल नहीं है:

- `npm run update`, जो नई सेटिंग्स जोड़ता है, बदले गए डिफ़ॉल्ट लागू करता है और किसी अपडेट के मेजर संस्करण छोड़ने से पहले रुक जाता है: इसके बजाय [त्वरित शुरुआत अपडेट करें](#त्वरित-शुरुआत-अपडेट-करें) फ़ाइल को फिर से डाउनलोड करता है।
- `npm run backup` और `npm run restore`, और Admin Dashboard में सर्वर सेटअप उनके बैकअप के बारे में जो दिखाता है: इसके बजाय [त्वरित शुरुआत का बैकअप लें](#त्वरित-शुरुआत-का-बैकअप-लें) यह काम हाथ से करता है।
- `npm run doctor`, और वे जाँचें जो `npm start` OneUptime शुरू करने से पहले और बाद में करता है: त्वरित शुरुआत का अपना doctor है, जो नीचे दिया गया है।
- सर्वर के हिसाब से तय की गई मेमोरी सीमाएँ: 16 GB से कम मेमोरी होने पर, फ़ाइल के हेडर में दिखाए अनुसार इन्हें `.env` में ख़ुद सेट करें।
- कम-RAM और स्केल ओवरले, साथ आने वाला ClamAV, और Valkey की append-only फ़ाइल (`VALKEY_APPEND_ONLY`)।
- OTLP over gRPC on port 4317, which the full install opens: the quickstart opens it only while `.env` sets `ONEUPTIME_OTLP_GRPC_PORT`, as the file's header shows.
- A certificate authority of your own (`TRUSTED_CA_CERTIFICATES_FILE`): the quickstart mounts no such file.

यदि आपके पास पहले से Compose v2 प्लगइन के साथ Docker है और आप रिपॉज़िटरी क्लोन किए बिना या होस्ट पर Node.js इंस्टॉल किए बिना OneUptime शुरू करना चाहते हैं, तो स्टैंडअलोन `compose.quickstart.yml` फ़ाइल को, उसके साथ प्रोब की seccomp प्रोफ़ाइल रखकर, डाउनलोड करें और उसी फ़ोल्डर में चलाएँ:

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml up -d
```

पहली बार शुरू होने पर, `init-secrets` स्थायी Docker वॉल्यूम में रैंडम 256-बिट सीक्रेट बनाता है ताकि रीस्टार्ट उन्हें अपने-आप दोबारा इस्तेमाल करें, और ClickHouse कॉन्फ़िगरेशन सीधे Compose फ़ाइल के भीतर जुड़ा है। प्रोब आपके सिंथेटिक मॉनिटर के ब्राउज़र को पूर्ण इंस्टॉल की तरह ही सीमित करके चलाता है, जिसकी seccomp प्रोफ़ाइल `compose.quickstart.seccomp.json` में है: इसे उसी फ़ोल्डर में रखें, वरना शुरुआत कुछ भी बदलने से पहले रुक जाती है।

कस्टम `HOST`, HTTPS, पोर्ट, ईमेल या अपने सीक्रेट सेट करने के लिए `compose.quickstart.yml` के साथ एक मानक `.env` फ़ाइल रखें और `docker compose -f compose.quickstart.yml up -d` फिर से चलाएँ। [`config.example.env`](https://github.com/OneUptime/oneuptime/blob/release/config.example.env) में ऐप, ingress, प्रोब और Runner के लिए जो भी सेटिंग है, वह वहाँ काम करती है, और उसका डिफ़ॉल्ट वही है जो पूर्ण इंस्टॉल में है। जिस मान में `$` या `#` हो, उसे सिंगल कोट्स में रखें, जैसे `GLOBAL_EMAIL_SMTP_PASSWORD='p@ss$word #1'`: इनके बिना Compose `$` को किसी वेरिएबल की शुरुआत और `#` को किसी टिप्पणी की शुरुआत मानता है।

फिर ऐप चालू होने पर अपने लॉग में जो साइन-अप लिंक लिखता है, उससे एडमिन खाता बनाएँ: पहला खाता सिर्फ़ वही लिंक बना सकता है, क्योंकि उसमें सर्वर का सेटअप टोकन होता है। यह कमांड उसे ढूँढती है:

```bash
docker compose -f compose.quickstart.yml logs app | grep "Create the admin account at"
```

जब कुछ काम न करे, तो `compose.quickstart.yml` के बगल में त्वरित शुरुआत का doctor चलाएँ। यह OneUptime की अपनी इमेज पर, त्वरित शुरुआत के नेटवर्क पर चलता है, इसलिए इसे न रिपॉज़िटरी चाहिए, न Node.js:

```bash
docker compose -f compose.quickstart.yml run --rm doctor
```

It checks that PostgreSQL, Valkey and ClickHouse answer and that the app is ready, asks OneUptime what it sees of itself, as `npm run doctor` does, and lists what is wrong, worst first, each with its fix, then what is worth knowing but no fault, marked •, such as which products are switched off. It exits with `1` when something marked ✗ needs fixing, and takes `--json` and `--quiet` as `npm run doctor` does. It does not see the containers themselves, and says to run `docker compose -f compose.quickstart.yml ps` for them, unless you hand it the Docker socket, read-only, for that run:

```bash
docker compose -f compose.quickstart.yml run --rm -u root -v /var/run/docker.sock:/var/run/docker.sock:ro doctor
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

`config.env` में आपके इंस्टॉल का हर पासवर्ड और हर कुंजी होगी। `npm start` उन्हें लिखने से पहले इसे सिर्फ़ आपके पढ़ने और लिखने लायक बना देता है (मोड `600`), और ऐसी `config.env` के बारे में चेतावनी देता है जिसे सर्वर के दूसरे उपयोगकर्ता पढ़ सकते हैं। देखें [अपने सीक्रेट स्टोर में सीक्रेट रखें](/docs/self-hosted/hardening#keep-secrets-in-your-secret-store)।

`config.example.env` उन सेटिंग्स की सूची देती है जिन्हें ज़्यादातर इंस्टॉल बदलते हैं। OneUptime का सर्वर जो भी दूसरी सेटिंग पढ़ता है, वह भी `config.env` में काम करती है, जैसे साइन-इन की दर सीमा के लिए `IDENTITY_LOGIN_RATE_LIMIT_PER_IP_PER_WINDOW=50`: `npm start` उसे OneUptime तक पहुँचाता है, और जो सेटिंग आप सेट नहीं करते, वह अपना डिफ़ॉल्ट रखती है।

The [Settings Reference](/docs/self-hosted/settings-reference) lists every setting, with its default and the Helm chart's value that sets it.

`config.env` में ऐसे नाम के बारे में `npm start` चेतावनी देता है जिसे OneUptime का कोई हिस्सा नहीं पढ़ता, और वह सेटिंग बताता है जो शायद आपका मतलब थी:

```text
  ! PORT in config.env is not a setting OneUptime reads, so it does nothing. Did you mean ONEUPTIME_HTTP_PORT?
```

यह सिर्फ़ एक चेतावनी है: OneUptime शुरू हो जाता है। `npm run doctor` भी यही बताता है, सुधार के साथ। Docker Compose जो प्रोब और Runner शुरू करता है, वे अपनी `GLOBAL_PROBE_1_...`, `GLOBAL_PROBE_2_...` और `GLOBAL_RUNNER_...` सेटिंग्स लेते हैं; उनमें से किसी को कोई दूसरी सेटिंग देने के लिए उसे `docker-compose.override.yml` में उस सेवा के `environment` में जोड़ें।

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

`npm start` **OneUptime is up!** के बाद जो साइन-अप लिंक दिखाता है, जैसे `http://localhost/accounts/register?setup=...`, उसे खोलें और साइन अप करें। नए इंस्टेंस का पहला खाता उसका मास्टर एडमिन बनता है, जो `/admin` पर Admin Dashboard खोल सकता है। वह खाता सिर्फ़ ऐसा लिंक बना सकता है जिसमें सर्वर का सेटअप टोकन, यानी `config.env` का `ONEUPTIME_SETUP_TOKEN`, हो: उसके बिना साइन-अप मना कर दिया जाता है, ताकि जो कोई आपके सर्वर को सबसे पहले पा ले, वह ख़ुद को उसका एडमिन न बना सके। `npm run status-check` लिंक फिर से दिखाता है। सर्वर पर एक खाता बन जाने के बाद टोकन इस्तेमाल नहीं होता।

ब्राउज़र के बिना खाता बनाने के लिए, पहली बार शुरू करने से पहले `config.env` में `ONEUPTIME_FIRST_ADMIN_EMAIL` और `ONEUPTIME_FIRST_ADMIN_PASSWORD` (15 से 100 अक्षर) सेट करें: OneUptime शुरू होते समय खाता बनाता है, और फिर आप `config.env` से पासवर्ड हटा सकते हैं। `https://oneuptime.com/install.sh` वाला इंस्टॉलर इन्हें पूछता है।

जो कोई भी पेज तक पहुँच सकता है, वह आपके बाद साइन अप कर सकता है। इसे रोकने के लिए Admin Dashboard खोलें, **सेटिंग्स > प्रमाणीकरण** पर जाएँ और **साइन अप करने दें** बंद करें। जिन लोगों को आप किसी प्रोजेक्ट में बुलाते हैं, वे फिर भी अपना खाता बना सकते हैं। पहली शुरुआत से ही साइन-अप बंद रखने के लिए, उससे पहले `config.env` में `DISABLE_SIGNUP=true` सेट करें: OneUptime इसे एक बार पढ़ता है, जब सर्वर नया होता है, और उसके बाद से स्विच तय करता है।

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
| `ONEUPTIME_SETUP_TOKEN` | नए सर्वर का पहला खाता, यानी उसका एडमिन, बनाना: यह सिर्फ़ ऐसा साइन-अप लिंक कर सकता है जिसमें यह टोकन हो। सर्वर पर खाता बन जाने के बाद इसका इस्तेमाल नहीं होता। |

> [!IMPORTANT]
> OneUptime शुरू हो जाने के बाद सीक्रेट न बदलें। PostgreSQL अपना पासवर्ड सिर्फ़ डेटाबेस बनाते समय लेता है, और बाद में सिर्फ़ `ENCRYPTION_SECRET` बदलने से पुराने से एन्क्रिप्ट किया हर मान पढ़ा नहीं जा सकता: इसके बजाय उसे `npm run rotate-encryption-secret` से रोटेट करें, जो सहेजे गए हर मान को नई कुंजी से फिर से एन्क्रिप्ट करता है। इसीलिए `npm start` `DATABASE_PASSWORD` और `ENCRYPTION_SECRET` सिर्फ़ नए इंस्टॉल पर सेट करता है, PostgreSQL के अपना डेटाबेस बनाने से पहले।

Docker CLI के साथ, पहली बार शुरू करने से पहले `config.env` को सिर्फ़ अपना बनाएँ और प्लेसहोल्डर ख़ुद बदलें:

```bash
chmod 600 config.env
while grep -q "please-change-this-to-random-value" config.env; do
  sed -i "0,/please-change-this-to-random-value/{s/please-change-this-to-random-value/$(openssl rand -hex 32)/}" config.env
done
grep -c "please-change-this" config.env
```

आख़िरी कमांड `0` दिखाती है: कोई प्लेसहोल्डर नहीं बचा। लूप GNU `sed` इस्तेमाल करता है, जो हर Linux सर्वर पर होता है, और जो फ़ाइल का मोड बनाए रखता है।

## HTTPS सेट अप करें

OneUptime serves plain HTTP until you choose one of three ways to add HTTPS:

| | Let OneUptime get a certificate | Use your own certificate | Use your own reverse proxy |
| --- | --- | --- | --- |
| **TLS ends at** | OneUptime's `ingress`, with a free Let's Encrypt certificate it renews itself | OneUptime's `ingress`, with a certificate you give it: from your own certificate authority, a wildcard, or one you bought | Your proxy: Caddy, Nginx or a load balancer |
| **You need** | A public domain name pointing at the server, and ports 80 and 443 reachable from the internet | A certificate for your domain and its private key | A proxy, and a certificate for your domain |
| **Settings** | `PROVISION_SSL=true`, `HTTP_PROTOCOL=https` | `SSL_CERTIFICATE_FILE`, `SSL_CERTIFICATE_KEY_FILE`, `HTTP_PROTOCOL=https` | `PROVISION_SSL=false`, `HTTP_PROTOCOL=https`, `TRUSTED_PROXY_HOPS=2` |
| **Status pages on custom domains** | Work with no extra setup | Free certificates with `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt`, or one you upload for each domain | Your proxy has to serve those domains too: see [Custom domains behind your own proxy](#custom-domains-behind-your-own-proxy) |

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

`HOST` एक डोमेन नाम होना चाहिए: OneUptime किसी IP पते या `localhost` के लिए सर्टिफ़िकेट नहीं ले सकता। ख़ाली छोड़ने पर `npm start` अपने-आप `LETS_ENCRYPT_ACCOUNT_KEY` बना देता है, और `LETS_ENCRYPT_NOTIFICATION_EMAIL` को Let's Encrypt से नवीनीकरण सूचनाएँ मिलती हैं।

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

Set them besides the settings of [Let OneUptime get a certificate](#oneuptime-को-सर्टिफ़िकेट-लेने-दें), and restart with `npm start`. A `config.env` from before these settings does not have their lines: `npm run update` adds them.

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

The [standalone quickstart](#स्टैंडअलोन-त्वरित-शुरुआत-न-क्लोन-न-nodejs) mounts no `certs` folder: to use your own certificate, run OneUptime with the installer.

### अपनी ख़ुद की रिवर्स प्रॉक्सी इस्तेमाल करें

ये चरण प्रॉक्सी को उसी सर्वर पर चलाते हैं जिस पर OneUptime है। अगर आपकी प्रॉक्सी किसी दूसरी मशीन पर चलती है, तो पहला चरण छोड़ दें, प्रॉक्सी को इस सर्वर के पोर्ट 80 की ओर करें, और अपने क्लाउड प्रदाता के फ़ायरवॉल से पोर्ट 80 और 443 तक सिर्फ़ प्रॉक्सी को पहुँचने दें: जो विज़िटर प्रॉक्सी को छोड़कर OneUptime तक पहुँचता है, वह वह पता चुन सकता है जिससे OneUptime उसे गिनता है।

:::steps
#### ingress को पोर्ट 80 और 443 से हटाएँ

प्रॉक्सी को पोर्ट 80 और 443 चाहिए, इसलिए ingress को दूसरे पोर्ट पर ले जाएँ और उन्हें सिर्फ़ इस सर्वर के लूपबैक पते `127.0.0.1` पर प्रकाशित करें, ताकि विज़िटर सिर्फ़ आपकी प्रॉक्सी से होकर OneUptime तक पहुँचें:

```ini title="config.env"
ONEUPTIME_HTTP_PORT=127.0.0.1:8080
STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443
ONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:4317
```

The last line keeps OTLP over gRPC on the loopback address too. [Through your own proxy](#through-your-own-proxy) passes it on from your proxy.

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
> OTLP over HTTP (`/otlp`) reaches OneUptime through your proxy as it is. For OTLP over gRPC, have your proxy pass it on to port 4317: see [Through your own proxy](#through-your-own-proxy).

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

Without TLS, anyone on the network between the exporter and OneUptime can read the ingestion key and the telemetry, so use port 4317 on a network you trust. Over the internet, send gRPC over TLS: to port 443 when OneUptime serves its address over HTTPS itself, with a Let's Encrypt certificate (`PROVISION_SSL=true`) or [your own](#use-your-own-certificate) (`SSL_CERTIFICATE_FILE`), or through your own proxy.

### Through your own proxy

Your proxy ends TLS and passes gRPC on to port 4317 as HTTP/2 without TLS. With the proxy on this server, publish the port on the loopback address only, as [Use your own reverse proxy](#अपनी-ख़ुद-की-रिवर्स-प्रॉक्सी-इस्तेमाल-करें) does:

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

OneUptime counts each visitor by the address they connect from: the sign-in limits, the other limits per address, and the IP allowlists of status pages and dashboards all read it. Three setups need a setting for that address to be the visitor's own:

| सेटअप | सेटिंग |
| --- | --- |
| लोग IPv6 से OneUptime तक पहुँचते हैं, उदाहरण के लिए `AAAA` रिकॉर्ड के ज़रिए | OneUptime के नेटवर्क पर IPv6, `docker-compose.override.yml` में |
| OneUptime के सामने आपकी अपनी रिवर्स प्रॉक्सी है | `TRUSTED_PROXY_HOPS=2`, और ingress `127.0.0.1` पर प्रकाशित ([अपनी ख़ुद की रिवर्स प्रॉक्सी इस्तेमाल करें](#अपनी-ख़ुद-की-रिवर्स-प्रॉक्सी-इस्तेमाल-करें) देखें) |
| A load balancer that ends each connection itself is in front: DigitalOcean's, Hetzner's, a Linode NodeBalancer, an AWS Classic Load Balancer, HAProxy | `INGRESS_PROXY_PROTOCOL=true`, with the load balancer's addresses (see [Behind a load balancer that sends the PROXY protocol](#behind-a-load-balancer-that-sends-the-proxy-protocol)) |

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

The [standalone quickstart](#स्टैंडअलोन-त्वरित-शुरुआत-न-क्लोन-न-nodejs) takes both settings in its `.env`. Its probe reaches the ingress by its name on the quickstart's own network, so point it at the port that takes requests without the PROXY protocol there too, with `GLOBAL_PROBE_1_ONEUPTIME_URL=http://ingress:7848` in the same `.env`: otherwise it shows Disconnected and runs no monitor.

To turn it off, empty `INGRESS_PROXY_PROTOCOL` in `config.env`, turn it off at the load balancer, and run `npm start`.

जब कई लोग एक ही निजी नेटवर्क पते से साइन इन करते हैं, तो Admin Dashboard का **OneUptime स्वास्थ्य** पेज यह बताता है, और वह सेटिंग भी जो इसे बदलती है।

## Behind an outbound proxy

When this server reaches the internet only through a proxy, three parts of OneUptime need it. Each takes it from a place of its own:

| What reaches the internet | Where its proxy is set |
| --- | --- |
| OneUptime's app and global Runner, and the worker, critical worker and telemetry writer of the scale overlay: email and SMS providers, Slack, Microsoft Teams, webhooks, LLM providers and Let's Encrypt | `HTTPS_PROXY`, `HTTP_PROXY` and `NO_PROXY` in `config.env` |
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

### Start OneUptime with the proxy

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

### Start OneUptime with your certificate authority

```bash
npm start
```

`npm start` checks the file first. It stops when the file is missing or holds no certificate, and says how many certificate authorities OneUptime trusts.
:::

Docker Compose mounts the file, read-only, in the app, the ingress, the probes and the global Runner, and in the worker, the critical worker and the telemetry writer of the scale overlay. Each of them trusts it besides the public certificate authorities: for email, single sign-on, webhooks, LLM providers, Let's Encrypt or [your own ACME server](#order-certificates-from-another-acme-server-or-over-dns), and every monitor. As they start, the probes also give it to the browsers of synthetic monitors. The [standalone quickstart](#स्टैंडअलोन-त्वरित-शुरुआत-न-क्लोन-न-nodejs) mounts no such file: to trust a certificate authority of your own, run OneUptime with the installer.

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
| **सीक्रेट** | `config.env` का कोई भी मान अब `please-change-this-to-random-value` प्लेसहोल्डर नहीं है। देखें [रैंडम सीक्रेट बनाएँ](#रैंडम-सीक्रेट-बनाएँ), और जो इंस्टॉलेशन प्लेसहोल्डर वाले `DATABASE_PASSWORD` के साथ शुरू हुआ, उसके लिए [डेटाबेस पासवर्ड बदलें](#डेटाबेस-पासवर्ड-बदलें)। `config.env` सिर्फ़ आप पढ़ सकते हैं: जब सर्वर के दूसरे उपयोगकर्ता उसे पढ़ सकते हैं, तो `npm run doctor` यह बताता है, और `npm run doctor -- --fix` इसे बदल देता है। देखें [अपने सीक्रेट स्टोर में सीक्रेट रखें](/docs/self-hosted/hardening#keep-secrets-in-your-secret-store)। |
| **HTTPS** | लोग OneUptime तक HTTPS से पहुँचते हैं और `HTTP_PROTOCOL=https` सेट है। देखें [HTTPS सेट अप करें](#https-सेट-अप-करें)। |
| **साइन-अप** | आपकी टीम के खाते बन जाने के बाद, Admin Dashboard में **सेटिंग्स > प्रमाणीकरण** के तहत **साइन अप करने दें** बंद करें। |
| **साइन-इन लिंक** | साइन-इन पेज लोगों को ईमेल पर ऐसा लिंक भेजने का विकल्प देता है जिससे वे साइन इन करते हैं, और इसके लिए मेल सर्वर चाहिए। अगर आप यह नहीं चाहते, तो Admin Dashboard में **सेटिंग्स > प्रमाणीकरण** के तहत **लोगों को ईमेल किए गए लिंक से साइन इन करने दें** बंद करें। देखें [ईमेल किए गए लिंक से साइन इन करें](/docs/introduction/your-account#ईमेल-किए-गए-लिंक-से-साइन-इन-करें)। |
| **फ़ायरवॉल** | इंटरनेट के लिए सिर्फ़ पोर्ट 80 और 443 (और SSH) खुले हैं। OneUptime PostgreSQL का पोर्ट 5400 सिर्फ़ `127.0.0.1` पर प्रकाशित करता है। आप जो भी दूसरा पोर्ट प्रकाशित करें, उसे अपने क्लाउड प्रदाता के फ़ायरवॉल से बंद करें: `ufw` नियम उन पोर्ट पर लागू नहीं होते जिन्हें Docker प्रकाशित करता है। |
| **बूट पर शुरू होना** | Docker हर बूट पर शुरू होता है, ताकि रीबूट के बाद OneUptime फिर से चालू हो जाए। systemd वाले सर्वर पर `systemctl is-enabled docker` `enabled` दिखाता है; अगर नहीं दिखाता, तो `sudo systemctl enable docker` चलाएँ। इंस्टॉलर इसे चालू करता है, और जब यह बंद हो, तो `npm start` और `npm run doctor` यह बताते हैं। |
| **विज़िटर के पते** | Admin Dashboard का **OneUptime स्वास्थ्य** पेज यह नहीं बताता कि कई लोग एक ही पते से साइन इन करते हैं। [विज़िटर के पते](#विज़िटर-के-पते) देखें। |
| **बैकअप** | PostgreSQL का बैकअप हर दिन होता है और कॉपियाँ सर्वर से बाहर जाती हैं। देखें [बैकअप और रीस्टोर](#बैकअप-और-रीस्टोर)। रीस्टोर का अभ्यास किया जा चुका है: देखें [आपदा रिकवरी](/docs/installation/disaster-recovery#रीस्टोर-का-अभ्यास-करें)। |
| **ईमेल** | Admin Dashboard में **सेटिंग्स > सूचनाएँ > ईमेल** के तहत एक मेल सर्वर सेट है, ताकि OneUptime निमंत्रण और सूचनाएँ भेज सके। देखें [SMTP](/docs/emails/smtp)। |
| **डिस्क** | ख़ाली जगह पर नज़र रखी जाती है। ClickHouse आपकी रखी टेलीमेट्री के साथ बढ़ता है (देखें [साइज़िंग और क्षमता नियोजन](/docs/installation/sizing)); हर कंटेनर का लॉग 50 MB (3 रोटेटेड फ़ाइलें) तक सीमित है। Docker का डेटा रूट ऐसी डिस्क पर है जिसमें बढ़ने की जगह है: देखें [OneUptime का डेटा उसकी अपनी डिस्क पर रखें](#oneuptime-का-डेटा-उसकी-अपनी-डिस्क-पर-रखें)। |
| **अपडेट** | OneUptime हफ़्ते में कम से कम एक बार अपडेट होता है। रिलीज़ अक्सर आती हैं। देखें [OneUptime अपडेट करें](#oneuptime-अपडेट-करें)। |
| **बाहर से निगरानी** | OneUptime के रुकने पर OneUptime के बाहर किसी को इसकी ख़बर मिलती है। देखें [OneUptime पर बाहर से नज़र रखें](#oneuptime-पर-बाहर-से-नज़र-रखें)। |
| **अपने मेट्रिक्स** | OneUptime अपने मेट्रिक्स, ट्रेस और लॉग अपने से बाहर किसी ऐसी चीज़ को भेजता है जो उन पर अलर्ट करती है। देखें [OneUptime की निगरानी करें](/docs/self-hosted/monitor-oneuptime)। |
| **हाई अवेलेबिलिटी** | अगर इसकी ज़रूरत है, तो Kubernetes पर [Helm चार्ट](https://artifacthub.io/packages/helm/oneuptime/oneuptime) पर जाएँ। देखें [OneUptime को स्थानांतरित करें](/docs/installation/move)। |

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

PostgreSQL में वह सब है जो आप कॉन्फ़िगर करते हैं: मॉनिटर, घटनाएं, स्थिति पृष्ठ, उपयोगकर्ता। `npm run backup` उसका डंप `Backups` फ़ोल्डर की एक फ़ाइल में लिखता है, और `npm start` इसे हर रात के लिए शेड्यूल करता है। Enterprise Edition, Admin Dashboard से PostgreSQL और ClickHouse का शेड्यूल पर आपके अपने स्टोरेज में बैकअप भी ले सकता है: देखें [बैकअप](/docs/installation/backups)। [आपदा रिकवरी](/docs/installation/disaster-recovery) में बताया गया है कि बैकअप का हर तरीका कितना खो सकता है, और रीस्टोर का अभ्यास कैसे करें।

:::steps
### बैकअप स्क्रिप्ट को डेटाबेस पासवर्ड दें

`DATABASE_PASSWORD` को अपने-आप उपयोग करने के लिए `config.env` में `DATABASE_BACKUP_PASSWORD` ख़ाली छोड़ दें (या यदि PostgreSQL बाहरी है तो अलग पासवर्ड सेट करें)।

### बैकअप चलाएँ

```bash
npm run backup
```

यह `sudo` के बिना सीधे Docker चलाता है और `Backups/db-<date>T<time>Z-v<version>.backup` लिखता है, जिसका नाम उसके शुरू होने के समय (UTC में) और उसे बनाने वाले OneUptime संस्करण पर रखा जाता है। सफल बैकअप के बाद यह उससे `BACKUP_KEEP_DAYS` दिन से ज़्यादा पहले बने बैकअप हटा देता है (डिफ़ॉल्ट रूप से 14; 0 सबको रखता है), और जब फ़ोल्डर में पिछले बैकअप के आकार और उसके पाँचवें हिस्से से कम जगह होती है, तो यह शुरू होने से मना कर देता है, ताकि उस डिस्क को न भर दे जिस पर डेटाबेस रहता है। `config.env` (विशेषकर `ENCRYPTION_SECRET`, या वह फ़ाइल जिसका नाम `ENCRYPTION_SECRET_FILE` देता है) का अलग से बैकअप लें। इसे उस उपयोगकर्ता के रूप में चलाएँ जिसकी `config.env` है, या root के रूप में: निजी `config.env` को कोई और नहीं पढ़ सकता।

हर रन OneUptime को बताता है कि वह कैसा रहा, इसलिए Admin Dashboard में सर्वर सेटअप दिखाता है कि पिछला बैकअप कब पूरा हुआ, और बताता है जब कोई बैकअप विफल हुआ हो या पिछला बैकअप एक हफ़्ते से ज़्यादा पुराना हो। जिस रन का dump विफल हुआ, वह यह बताता है और एक त्रुटि के साथ खत्म होता है, ताकि cron job भी जान सके।

विफल होने वाला बैकअप, या एक हफ़्ते तक कोई बैकअप न बनना, OneUptime स्वास्थ्य में ठीक करने वाली चीज़ है, और मास्टर एडमिन को उनकी [आउटेज सूचनाएँ](/docs/emails/email-providers#ईमेल-या-प्रोब-रुकने-पर-जानकारी-पाएँ) इसकी ख़बर देती हैं, और बैकअप फिर से काम करने पर एक बार और।

### रात का बैकअप जाँचें

`npm start` `npm run backup` को हर दिन इस सर्वर के समय से 03:00 बजे के लिए शेड्यूल करता है: root के रूप में चलने पर systemd टाइमर `oneuptime-backup.timer` से, वरना `/etc/cron.d/oneuptime-backup` में, वरना आपके crontab में। हर शेड्यूल किया गया रन अपना किया हुआ `Backups/backup.log` में लिखता है, और अपने डंप के अलावा डिस्क पर 2 GB ख़ाली छोड़ता है (20 GB से छोटी डिस्क पर उसका दसवाँ हिस्सा): जगह कम होने पर वह कोई डंप नहीं बनाता, और सर्वर सेटअप बताता है कि बैकअप डिस्क में जगह न होने से विफल हुआ। जहाँ यह systemd टाइमर है, वहाँ यह कमांड बताती है कि वह अगली बार कब चलेगा:

```bash
systemctl list-timers oneuptime-backup.timer
```

crontab में `crontab -l` इसे दिखाता है। किसी दूसरे समय पर बैकअप लेने के लिए `config.env` में `BACKUP_AT` सेट करें (जैसे `BACKUP_AT=01:30`) और `npm start` चलाएँ। शेड्यूल बंद करने के लिए `BACKUP_SCHEDULE=off` सेट करें और `npm start` चलाएँ। जब शेड्यूल नहीं है या पुराना है, तो `npm run doctor` यह बताता है, और `npm run doctor -- --fix` उसे वापस लगा देता है। जब तक Enterprise Edition के शेड्यूल किए गए बैकअप चालू हैं, या आपका अपना कोई cron job `npm run backup` चलाता है, `npm start` कुछ भी शेड्यूल नहीं करता। `backup.sh` और `restore.sh` अपने ही फ़ोल्डर से चलते हैं, इसलिए `bash /opt/oneuptime/backup.sh` किसी भी फ़ोल्डर से काम करता है।

### जाँचें कि बैकअप रीस्टोर होता है

लिखा जा चुका बैकअप ज़रूरी नहीं कि रीस्टोर भी हो। किसी बैकअप की जाँच के लिए चलाएँ:

```bash
npm run backup -- --verify
```

बैकअप के बाद यह `pg_restore --exit-on-error` से डंप को Docker में एक अस्थायी PostgreSQL में रीस्टोर करता है, उसके प्रोजेक्ट गिनता है, और अस्थायी PostgreSQL हटा देता है। OneUptime जो भी इस्तेमाल करता है, उसमें कुछ नहीं बदलता। जब डंप रीस्टोर नहीं होता, तो रन कारण बताता है और एक त्रुटि के साथ ख़त्म होता है, और डंप रखा जाता है। `config.env` में `BACKUP_VERIFY=weekly` सेट करें, तो रात का बैकअप हफ़्ते में एक बार अपने डंप की जाँच करता है, और जो जाँच पास नहीं हुई, उसके बाद हर रात।

जाँच को उस जगह ख़ाली डिस्क चाहिए जहाँ Docker अपना डेटा रखता है, डेटाबेस की दूसरी कॉपी के लिए। जब जगह काफ़ी न हो, या Docker अस्थायी PostgreSQL शुरू न कर सके, तो जाँच नहीं चलती: रन कारण बताता है और एक त्रुटि के साथ ख़त्म होता है, और बैकअप रखा जाता है। हर जाँच OneUptime को बताती है कि वह कैसी रही, इसलिए सर्वर सेटअप दिखाता है कि पिछली बार कोई बैकअप कब रीस्टोर हुआ और रीस्टोर में कितना समय लगा। `BACKUP_VERIFY=weekly` के साथ 30 दिन में कोई जाँच पास न होने पर सर्वर सेटअप बताता है कि बैकअप का रीस्टोर होना साबित नहीं हुआ है।

### बैकअप को सर्वर से बाहर कॉपी करें

डेटाबेस वाली डिस्क पर रखा बैकअप उस डिस्क के ख़राब होने पर नहीं बचता।

`config.env` में `BACKUP_OFFSITE_DESTINATION` सेट करें, तो `npm run backup` अपना बनाया हर बैकअप वहाँ कॉपी करता है, जाँचता है कि कॉपी का आकार बैकअप जितना है, और वहाँ उससे `BACKUP_KEEP_DAYS` दिन से ज़्यादा पहले बनी कॉपियाँ हटा देता है, अभी बनाई गई कॉपी कभी नहीं। यह `rclone/rclone` Docker इमेज में rclone से कॉपी करता है, इसलिए कुछ इंस्टॉल नहीं करना पड़ता। जैसा यह आता है, ख़ाली छोड़ने पर बैकअप सिर्फ़ इसी सर्वर पर रहते हैं। `BACKUP_OFFSITE_DESTINATION` इनमें से एक है:

- `s3://my-bucket/oneuptime`: Amazon S3 बकेट का एक फ़ोल्डर। बकेट का क्षेत्र `BACKUP_OFFSITE_REGION` में रखें (ख़ाली होने पर `us-east-1`), और एक्सेस कुंजी `BACKUP_OFFSITE_ACCESS_KEY_ID` और `BACKUP_OFFSITE_SECRET_ACCESS_KEY` में, या ऐसे सर्वर पर इनमें से कुछ भी नहीं जिसकी इंस्टेंस भूमिका बकेट इस्तेमाल कर सकती है।
- यही, S3 का प्रोटोकॉल बोलने वाले किसी स्टोरेज में, जैसे MinIO, Cloudflare R2, Backblaze B2 या Wasabi, उसका पता `BACKUP_OFFSITE_ENDPOINT` में रखकर, जैसे `https://<account-id>.r2.cloudflarestorage.com`।
- `sftp://backup@nas.example.com/oneuptime`: ऐसे सर्वर का एक फ़ोल्डर जिस तक आप SSH से पहुँचते हैं। पाथ उस सर्वर के रूट से होता है, इसलिए `sftp://backup@nas.example.com/~/oneuptime` `backup` के होम फ़ोल्डर का एक फ़ोल्डर है, और `nas.example.com:2222` पोर्ट 2222 से कनेक्ट करता है। यह उस प्राइवेट कुंजी से साइन इन करता है जिसका नाम `BACKUP_OFFSITE_SSH_KEY` देता है, वरना `~/.ssh/id_ed25519`, `id_ecdsa` या `id_rsa` से, और सिर्फ़ ऐसे सर्वर पर जिसकी कुंजी `~/.ssh/known_hosts` में है: उसे वहाँ डालने के लिए एक बार `ssh` से उससे कनेक्ट करें। ये बैकअप चलाने वाले उपयोगकर्ता की फ़ाइलें हैं; रात का बैकअप उस उपयोगकर्ता के रूप में चलता है जिसने `npm start` चलाया था।
- `/mnt/nas/oneuptime`: इसी सर्वर का एक फ़ोल्डर, जैसे वहाँ माउंट किया गया कोई नेटवर्क शेयर।

```bash title="config.env"
BACKUP_OFFSITE_DESTINATION=s3://my-bucket/oneuptime
BACKUP_OFFSITE_REGION=eu-west-1
BACKUP_OFFSITE_ACCESS_KEY_ID=your-access-key-id
BACKUP_OFFSITE_SECRET_ACCESS_KEY=your-secret-access-key
```

कुंजी को, या SSH खाते को, वहाँ फ़ाइलें लिखनी, पढ़नी, सूचीबद्ध करनी और हटानी होती हैं। `npm run doctor` इनमें से हर काम एक टेस्ट फ़ाइल से करता है, और बताता है कि कौन-सा विफल हुआ, ताकि कोई गलती रात के बैकअप से पहले दिख जाए। कुंजियाँ और पासफ़्रेज़ कभी दिखाए नहीं जाते, न `Backups/backup.log` में लिखे जाते हैं। सिर्फ़ PostgreSQL का बैकअप कॉपी होता है: नीचे बताए गए ClickHouse बैकअप नहीं।

जब कोई कॉपी विफल होती है, तो बैकअप `Backups` फ़ोल्डर में रहता है, रन कारण बताता है और एक त्रुटि के साथ ख़त्म होता है, और सर्वर सेटअप बैकअप को विफल दिखाता है: वह बताता है कि पिछला बैकअप सर्वर से बाहर कॉपी नहीं हुआ। वरना सर्वर सेटअप बताता है कि पिछला बैकअप सर्वर से बाहर कॉपी हुआ, या सिर्फ़ इसी सर्वर पर है।

`config.env` को भी, रीस्टोर के लिए ज़रूरी `ENCRYPTION_SECRET` के साथ, कॉपी करने के लिए `BACKUP_OFFSITE_INCLUDE_CONFIG=true` और `BACKUP_OFFSITE_PASSPHRASE` में एक लंबा पासफ़्रेज़ सेट करें। हर बैकअप के बगल में `config.env` उस पासफ़्रेज़ से एन्क्रिप्ट होकर `config-<date>T<time>Z-v<version>.env.enc` के रूप में कॉपी होती है। इसे पढ़ने के लिए, OpenSSL 1.1.1 या बाद के संस्करण से, जो पासफ़्रेज़ पूछता है:

```bash
openssl enc -d -aes-256-cbc -md sha256 -pbkdf2 -iter 600000 -in config-<date>T<time>Z-v<version>.env.enc -out config.env
```

पासफ़्रेज़ इस सर्वर के अलावा कहीं और रखें, जैसे किसी पासवर्ड मैनेजर में: उसके बिना `config.env` की कॉपी पढ़ी नहीं जा सकती।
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

`--with-clickhouse` पंक्तियाँ रखने वाली हर टेबल को केवल एक बार सहेजता है, उनके ऊपर बनी टेबल और व्यू को नहीं, जिन्हें OneUptime ख़ुद फिर से बनाता है। पंक्तियाँ बिना कम्प्रेशन के लिखी जाती हैं, और जब फ़ोल्डर में उनके लिए जगह नहीं होती तो रन मना कर दिया जाता है। दोनों में से कोई भी तरीका सुरक्षा इवेंट के पता और उपयोगकर्ता वॉल्ट नहीं सहेजता, जो केवल 30 दिनों तक याद रखते हैं कि कोई पता या उपयोगकर्ता कौन था।

नेटिव बैकअप के गंतव्य में `{BACKUP}` डंप का नाम बन जाता है, इसलिए हर बैकअप की अपनी जगह होती है: ClickHouse किसी बैकअप के ऊपर नहीं लिखता, इसलिए `{DAY}` वाला गंतव्य एक महीने बाद विफल हो जाता है, जब उस दिन का बैकअप वहाँ पहले से होता है। `File(...)` बैकअप को ClickHouse की डिस्क पर जगह चाहिए, और जगह कम होने पर रन मना कर दिया जाता है; यह अपने डंप के साथ हटा दिया जाता है। S3 में रखा बैकअप तब तक रहता है जब तक बकेट के अपने लाइफ़साइकल नियम उसे हटा नहीं देते। कुंजियाँ कभी किसी कमांड लाइन पर या बैकअप के आउटपुट में नहीं दिखतीं।

जब किसी रन का ClickHouse वाला हिस्सा विफल होता है, तो रन एक त्रुटि के साथ ख़त्म होता है, और सर्वर सेटअप बैकअप को विफल दिखाता है: वह बताता है कि PostgreSQL का बैकअप हो गया, पर ClickHouse का बैकअप विफल हुआ।

PostgreSQL के साथ ClickHouse को रीस्टोर करने के लिए `npm run restore -- --with-clickhouse` चलाएँ। यह एक्सपोर्ट को एक नए ClickHouse डेटाबेस में रीस्टोर करता है, और उसके बाद ही उसे OneUptime के डेटाबेस की जगह रखता है, जिसे वह उसके मटीरियलाइज़्ड व्यू के बिना `oneuptime_old_<time>` के रूप में रखता है। अगर कोई चरण विफल होता है, तो ClickHouse का डेटाबेस जैसा था वैसा ही रहता है। जब आप रीस्टोर किए गए डेटा से संतुष्ट हों, तो रीस्टोर के अंत में छपे कमांड से पुराने डेटाबेस को हटा दें।

इसके बजाय नेटिव बैकअप रीस्टोर करने के लिए `npm run restore -- --clickhouse-native-restore` चलाएँ: यह उसी तरह रीस्टोर होता है। बैकअप अपनी कुंजियों के बिना लिखता है कि वह कहाँ गया, डंप के बगल में `Backups/clickhouse-<date>T<time>Z-v<version>/native-backup.txt` में, इसलिए S3 वाला बैकअप `CLICKHOUSE_BACKUP_DESTINATION` की कुंजियों से रीस्टोर होता है। जब बैकअप में कोई एक्सपोर्ट नहीं होता, तो `--with-clickhouse` भी उसे रीस्टोर करता है। किसी और जगह से रीस्टोर करने के लिए उसका नाम दें: `npm run restore -- --clickhouse-native-restore="File('clickhouse-2026-12-01T0215Z-v18.3.0/')"`।

PostgreSQL रीस्टोर करने के लिए PostgreSQL चालू रखें और `config.env` में `DATABASE_RESTORE_*` सेट करें (`DATABASE_RESTORE_PASSWORD` ख़ाली छोड़ने पर `DATABASE_PASSWORD` इस्तेमाल होता है)। फिर `npm run restore` (या `bash restore.sh`) चलाएँ: यह `Backups` फ़ोल्डर का सबसे नया बैकअप रीस्टोर करता है, और पूछने से पहले दिखाता है कि वह बैकअप कब बना, कितना पुराना है, उसका आकार और उसे बनाने वाला संस्करण, और पाँच सबसे नए बैकअप की सूची देता है। कोई दूसरा बैकअप रीस्टोर करने के लिए उसका नाम दें: `npm run restore -- db-2026-12-01T0215Z-v18.3.0.backup`, या `DATABASE_RESTORE_FILENAME` को उसके नाम पर सेट करें। किसी पुरानी रिलीज़ के `db-<day of the month>.backup` नाम वाले बैकअप भी इसी तरह रीस्टोर होते हैं। पूछने से पहले यह भी जाँचा जाता है कि `ENCRYPTION_SECRET` वही कुंजी है जिससे बैकअप एन्क्रिप्ट हुआ था, और न होने पर यह रुक जाता है: `ENCRYPTION_SECRET` को वही मान दें जो बैकअप बनाने वाले इंस्टॉलेशन पर था, फिर इसे दोबारा चलाएँ।

रीस्टोर ख़ुद OneUptime को रोकता है, और अंत में उसे फिर से शुरू करता है, इसलिए उसे चलता रहने दें। कुछ भी बदलने से पहले यह डेटाबेस को जैसा है वैसा `Backups/before-restore-<date>T<time>Z-v<version>.backup` में सहेजता है (`npm run restore -- --no-safety-backup` यह छोड़ देता है)। यह बैकअप को एक नए डेटाबेस में रीस्टोर करता है, उसे इंस्टॉल किए गए OneUptime संस्करण तक लाता है, और उसके बाद ही उसे OneUptime के डेटाबेस की जगह रखता है, जिसे यह `oneuptimedb_old_<time>` के रूप में रखता है। अगर कोई चरण विफल होता है, तो यह बताता है कि कौन-सा, और OneUptime का डेटाबेस जैसा था वैसा ही रहता है। जब आप रीस्टोर किए गए डेटा से संतुष्ट हों, तो रीस्टोर के अंत में छपे कमांड से पुराना डेटाबेस हटा दें।

बैकअप OneUptime के उसी संस्करण पर रीस्टोर होता है जिसने उसे बनाया, या किसी नए संस्करण पर। किसी पुराने संस्करण पर लौटने के लिए पहले `config.env` में `APP_TAG` को उस पर सेट करें और `npm run update` चलाएँ, फिर उस संस्करण का बनाया बैकअप रीस्टोर करें। अपने PostgreSQL (`DATABASE_RESTORE_HOST`) के साथ, उसके उपयोगकर्ता को डेटाबेस बनाने का अधिकार चाहिए (`ALTER USER <user> CREATEDB;`), और उसे OneUptime के डेटाबेस का मालिक या superuser होना चाहिए।

> [!CAUTION]
> `restore.sh` पूरे डेटाबेस को बैकअप से बदल देता है: बैकअप बनने के बाद जो कुछ बदला, वह OneUptime से चला जाता है। यह शुरू करने से पहले पूछता है; जो बैकअप और डेटाबेस नाम यह दिखाए, उन्हें जाँच लें।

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

| सेवा | ख़ाली समय में | 100 मॉनिटर के साथ |
| --- | --- | --- |
| `ingress` | 397 MiB | 389 MiB |
| `app` | 623 MiB | 659 MiB |
| `probe-1` | 196 MiB | 173 MiB |
| `postgres` | 186 MiB | 198 MiB |
| `clickhouse` | 550 MiB | 574 MiB |
| `valkey` | 12 MiB | 13 MiB |
| कुल | 1,964 MiB | 2,006 MiB |

ख़ाली समय का मतलब है OneUptime के तैयार होने के 10 मिनट बाद, बिना किसी मॉनिटर के। 100 मॉनिटर के साथ का मतलब है हर मिनट जाँच करने वाले 100 Website मॉनिटर और उन्हें दिखाने वाला एक सार्वजनिक स्थिति पृष्ठ जोड़ने के 30 मिनट बाद। OneUptime शुरू होते समय सेवाएँ एक-दो मिनट तक ज़्यादा इस्तेमाल करती हैं: मिलाकर अधिकतम 3,639 MiB। ख़ाली समय में किसी भी सेवा ने एक CPU कोर के दसवें हिस्से से ज़्यादा इस्तेमाल नहीं किया।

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

`GLOBAL_PROBE_1_MEMORY_LIMIT` हर उस सर्वर पर 2048 MB होती है जहाँ इसे सेट किया जाता है: प्रोब और 1.5 GiB तक के एक सिंथेटिक रन के लिए जगह, इसलिए `probe-1` अपने सिंथेटिक रन एक-एक करके चलाता है, और शुरू होते समय उसका लॉग यही बताता है। यह उस चार-पाँचवें हिस्से में शामिल नहीं है, क्योंकि किसी रन का ब्राउज़र, आमतौर पर 600 से 900 MiB, अपनी मेमोरी केवल तब तक लेता है जब तक रन चलता है। जब तक `config.env` में `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY` या `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES` सेट है, `npm start` `probe-1` को कोई सीमा नहीं देता, और हर शुरुआत पर यह बताता है: रिलीज़ 18.3.0 या उससे पहले की `config.env` इन्हें `4` और `1610612736` पर सेट करती है, यानी एक साथ चार रन, हर एक 1.5 GiB तक, जो 2048 MB में नहीं समा सकते। सीमा सेट करवाने के लिए दोनों को ख़ाली कर दें।

`npm start` fills a setting that is empty or missing, and keeps a value you set: a setting you empty is sized again at the next start. With 16 GB or more it sets none, and each service keeps its own default. It sets none with the low-RAM overlay either, which limits every container itself. An install from before these settings has `VALKEY_MAX_MEMORY=2gb` in `config.env`, which `npm start` keeps: when it says the limits come to too much of the memory, empty that setting.

`npm start` यह भी `config.env` में `ONEUPTIME_MEMORY_SIZED_FOR` के रूप में लिखता है कि उसने सीमाएँ कितनी मेमोरी के लिए तय कीं। जब Docker की मेमोरी 5% से ज़्यादा बदलती है, जैसे सर्वर का आकार बदलने पर, तो यह हर उस सीमा का आकार फिर से तय करता है जिसमें अब भी उसका लिखा मान है। 16 GB या उससे अधिक पर, और स्केल ओवरले के बिना, यह उन्हें ख़ाली कर देता है, ताकि हर सेवा फिर से अपना डिफ़ॉल्ट ले। यह अपनी बदली हर सीमा छापता है। जो सीमा आपने बदली, वह वैसी ही रहती है जैसी आपने सेट की; जब वह उससे आधी से कम हो जो `npm start` उसे देता, तो `npm start` हर शुरुआत पर यह बताता है।

अपनी सीमा से अधिक मेमोरी चाहने वाली Node.js सेवा अपने लॉग में `JavaScript heap out of memory` के साथ रुक जाती है और फिर से शुरू होती है। अगर वह बार-बार फिर से शुरू होती रहे, तो `npm run doctor` बताता है कि कौन-सी सेटिंग बढ़ानी है। ClickHouse ऐसी क्वेरी को मना कर देता है जो उसे उसकी सीमा से आगे ले जाए, और भरा हुआ Valkey लिखने से मना कर देता है, जिन्हें टेलीमेट्री भेजने वाले फिर से आज़माते हैं। `probe-2` `GLOBAL_PROBE_2_NODE_MAX_HEAP_MB` लेता है, जिसे `npm start` आप पर छोड़ता है।

स्केल ओवरले के साथ, `npm start` हर सर्वर पर सीमाएँ तय करता है, 16 GB या उससे अधिक वाले पर भी, और उनके साथ ओवरले की `worker`, `critical-worker` और `telemetry-writer` सेवाओं के हीप भी। उसका Valkey `VALKEY_MAX_MEMORY` के बजाय `SCALE_VALKEY_MAX_MEMORY` लेता है, जो ख़ाली होने पर 4 GB है, और PostgreSQL 1 GB साझा बफ़र। इसलिए बाकी सेवाएँ छोटे हिस्से लेती हैं, हर रेप्लिका के लिए एक हीप, और ClickHouse मेमोरी के 85% में से बचा हुआ हिस्सा लेता है। किसी हीप को 8096 MB से ज़्यादा नहीं मिलता, जो इमेज का अपना डिफ़ॉल्ट है।

| सेटिंग | यह किसे सीमित करती है | मेमोरी में हिस्सा | कम से कम |
| --- | --- | --- | --- |
| `APP_NODE_MAX_HEAP_MB` | `app` का Node.js हीप, MB में | 1/8 | 1536 MB |
| `WORKER_NODE_MAX_HEAP_MB` | हर `worker` का Node.js हीप, MB में | 1/28 | 512 MB |
| `CRITICAL_WORKER_NODE_MAX_HEAP_MB` | हर `critical-worker` का Node.js हीप, MB में | 1/28 | 512 MB |
| `TELEMETRY_WRITER_NODE_MAX_HEAP_MB` | हर `telemetry-writer` का Node.js हीप, MB में | 1/40 | 384 MB |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse, बाइट में | 85% में से बाकी | 1024 MB |
| `GLOBAL_PROBE_1_NODE_MAX_HEAP_MB` | `probe-1` का Node.js हीप, MB में | 1/32 | 384 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | पूरा `probe-1`: उसकी Node.js प्रोसेस और उसके सिंथेटिक रन के ब्राउज़र | 1/8 | 2048 MB |
| `INGRESS_NODE_MAX_HEAP_MB` | `ingress` का Node.js हीप, MB में | 1/40 | 384 MB |
| `GLOBAL_RUNNER_NODE_MAX_HEAP_MB` | हर `global-runner` का Node.js हीप, MB में | 1/40 | 384 MB |

16 GB के सर्वर पर, जब हर लेयर अपनी दो रेप्लिका पर हो, सीमाएँ मिलकर मेमोरी का 85% होती हैं। `probe-1` 16 GB के सर्वर पर एक समय में एक सिंथेटिक रन चलाता है, 32 GB पर एक साथ दो, और 64 GB पर चार। जब `WORKER_REPLICAS`, `CRITICAL_WORKER_REPLICAS` या `TELEMETRY_WRITER_REPLICAS` ज़्यादा रेप्लिका चलाकर सीमाओं को मेमोरी के नौ-दसवें हिस्से से आगे ले जाता है, तो `npm start` बताता है कि कौन-सी सेटिंग घटानी है। 16 GB या उससे अधिक वाले सर्वर पर ओवरले हटा दें, तो `npm start` अपनी लिखी सीमाएँ ख़ाली कर देता है।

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

जब तक `config.env` में ओवरले का नाम है, `npm start`, `npm run update` और बाकी npm स्क्रिप्ट उसे जोड़ती हैं, और अगर आप `docker-compose.override.yml` रखते हैं, तो उसके बाद उसे भी। `SERVER_PRODUCTS=monitoring-and-status-pages` हर प्रोजेक्ट को वे उत्पाद देता है जिनके लिए ओवरले का आकार तय किया गया है: मॉनिटरिंग, स्थिति पृष्ठ, घटनाएं और ऑन-कॉल। ओवरले के साथ टेलीमेट्री इंजेशन बंद रहता है, `SERVER_PRODUCTS` चाहे जो कहे।

जहाँ Docker के पास 8 GB से कम है, वहाँ इंस्टॉलर पूछता है कि यह प्रोफ़ाइल चलानी है या नहीं, और टर्मिनल में `npm start` भी पूछता है: जवाब `config.env` में जाता है, और `ONEUPTIME_COMPOSE_OVERLAY=none` आपका इनकार याद रखता है, ताकि दोनों में से कोई फिर से न पूछे। पूरा स्टैक चलाने के लिए `ONEUPTIME_COMPOSE_OVERLAY=none` सेट करें, और `SERVER_PRODUCTS` को उन उत्पादों पर जो आप चाहते हैं, फिर `npm start` चलाएँ। जो `config.env` ओवरले का नाम `COMPOSE_FILE` में देती है, जैसा यह गाइड पहले कहती थी, वह काम करती रहती है।

### स्केल ओवरले और वैकल्पिक प्रोफ़ाइल (16+ GB सर्वर)

PostgreSQL, ClickHouse और Valkey की मेमोरी सीमा बढ़ाने, और चाहें तो Docker Compose प्रोफ़ाइल से समर्पित `worker`, `critical-worker`, `telemetry-writer` और `pgbouncer` लेयर अलग करने के लिए `docker-compose.scale.yml` जोड़ें:

```ini title="config.env"
COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml
COMPOSE_PROFILES=worker,critical-worker,telemetry-writer,pgbouncer
DISABLE_QUEUE_WORKERS=true
WORKER_QUEUES=-critical
TELEMETRY_WRITER_URL=http://telemetry-writer:3002
DATABASE_HOST=pgbouncer
DATABASE_PORT=6432
```

इन्हें `config.env` में रखें, नीचे की तालिका में से सिर्फ़ वे प्रोफ़ाइल और उनकी सेटिंग्स रखते हुए जिन्हें आप इस्तेमाल करते हैं, फिर `npm start` चलाएँ। `npm start` और `npm run update` Compose को `config.env` के साथ चलाते हैं, इसलिए दोनों ओवरले और उसकी प्रोफ़ाइल बनाए रखते हैं। `COMPOSE_PROFILES` में आपकी इस्तेमाल की हर प्रोफ़ाइल होती है: साथ आने वाले ClamAV के साथ, `COMPOSE_PROFILES=clamav,worker`। वे `docker-compose.override.yml` भी बनाए रखते हैं: Compose उसे अपने-आप सिर्फ़ तब पढ़ता है जब `COMPOSE_FILE` सेट न हो, इसलिए वे उसे उन फ़ाइलों के बाद जोड़ते हैं जिनके नाम `COMPOSE_FILE` देता है।

| प्रोफ़ाइल | यह क्या जोड़ती है | संबंधित `config.env` सेटिंग्स |
| --- | --- | --- |
| `worker` | समर्पित BullMQ क्यू वर्कर (`WORKER_REPLICAS`, डिफ़ॉल्ट `2`)। | `DISABLE_QUEUE_WORKERS=true` सेट करें ताकि `app` केवल API/UI/इंजेशन सँभाले। |
| `critical-worker` | वर्कर जो ऑन-कॉल पेजिंग और एस्केलेशन, प्रोब के नतीजे, टेलीमेट्री मॉनिटर के मूल्यांकन और नई घटनाओं के फ़ॉलो-अप अकेले सँभालते हैं, ताकि टेलीमेट्री की बाढ़ उन्हें धीमा न कर सके (`CRITICAL_WORKER_REPLICAS`, डिफ़ॉल्ट `2`)। | `WORKER_QUEUES=-critical` सेट करें, ताकि `app` और `worker` वे क्यू उनके लिए छोड़ दें। |
| `telemetry-writer` | निश्चित आकार की ClickHouse फैन-इन राइटर लेयर (`TELEMETRY_WRITER_REPLICAS`, डिफ़ॉल्ट `2`)। | `TELEMETRY_WRITER_URL=http://telemetry-writer:3002` सेट करें। |
| `pgbouncer` | आंतरिक पोर्ट `6432` पर PgBouncer ट्रांज़ैक्शन कनेक्शन पूलर। | `DATABASE_HOST=pgbouncer` और `DATABASE_PORT=6432` सेट करें। |

जब तक `config.env` किसी ऐसी लेयर को काम सौंपती है जो नहीं चलेगी, `npm start` कुछ भी शुरू करने से पहले रुक जाता है, और बताता है कि क्या जोड़ना है: बिना `worker` सेवा के `DISABLE_QUEUE_WORKERS=true` से क्यू को कोई नहीं सँभालता, यानी न कोई सूचना जाती और न कोई शेड्यूल किया गया जॉब चलता, और बिना `critical-worker` सेवा के `WORKER_QUEUES=-critical` से पेजिंग को कोई नहीं सँभालता। जब कोई लेयर किसी दूसरे सर्वर पर चलती है, जैसे ऐसे वर्कर जो इस सर्वर का Valkey साझा करते हैं, तो उसका नाम `config.env` में दें, जैसे `ONEUPTIME_TIERS_ON_OTHER_HOSTS=worker`।

`worker` कंटेनर केवल क्यू वर्कर शुरू करते हैं (`APP_ROLE=worker`), और `telemetry-writer` कंटेनर केवल टेलीमेट्री एंडपॉइंट (`APP_ROLE=telemetry-writer`): इनमें से कोई भी API, UI या दस्तावेज़ नहीं परोसता, और न ही gRPC पर OTLP या MQTT के लिए सुनता है। किसी एक से API, UI और दस्तावेज़ भी शुरू करवाने के लिए `config.env` में `WORKER_APP_ROLE=all` या `TELEMETRY_WRITER_APP_ROLE=all` सेट करें। `critical-worker` कंटेनर केवल क्रिटिकल क्यू के वर्कर शुरू करते हैं (`APP_ROLE=critical-worker`, `WORKER_QUEUES=critical`), `config.env` का `WORKER_QUEUES` बाकियों को चाहे जो दे।

ओवरले के साथ, `npm start` हर सेवा की मेमोरी सीमा सर्वर के हिसाब से तय करता है, `worker` और `telemetry-writer` के हीप भी, जैसा ऊपर मेमोरी सीमाओं वाला हिस्सा बताता है।

आप `POSTGRES_SHARED_BUFFERS`, `POSTGRES_EFFECTIVE_CACHE_SIZE`, `POSTGRES_MAX_CONNECTIONS`, `POSTGRES_WORK_MEM`, `POSTGRES_MAINTENANCE_WORK_MEM`, `POSTGRES_AUTOVACUUM_WORK_MEM`, `POSTGRES_AUTOVACUUM_MAX_WORKERS`, `CLICKHOUSE_MAX_CONCURRENT_QUERIES`, `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO`, `CLICKHOUSE_MARK_CACHE_SIZE`, `CLICKHOUSE_INDEX_MARK_CACHE_SIZE` और Valkey की मेमोरी के ज़रिये सीधे `config.env` में भी डेटास्टोर सीमाएँ ट्यून कर सकते हैं: इस ओवरले में वह `VALKEY_MAX_MEMORY` नहीं, बल्कि `SCALE_VALKEY_MAX_MEMORY` है (ख़ाली होने पर `4gb`)।

`pgbouncer` प्रोफ़ाइल के साथ, PostgreSQL सिर्फ़ वे कनेक्शन देखता है जो PgBouncer का पूल खोलता है: ज़्यादा से ज़्यादा `PGBOUNCER_DEFAULT_POOL_SIZE` (डिफ़ॉल्ट रूप से 200), जिसकी सीमा `PGBOUNCER_MAX_DB_CONNECTIONS` तय करता है। जब वे सब इस्तेमाल में होते हैं, तो स्टेटमेंट PgBouncer में इंतज़ार करते हैं और `PGBOUNCER_QUERY_WAIT_TIMEOUT` (30 सेकंड) के बाद मना कर दिए जाते हैं। **स्वास्थ्य > क्षमता** PgBouncer का पूल पढ़ता है: जैसे ही कोई स्टेटमेंट उसमें एक सेकंड इंतज़ार कर ले, या एक सेकंड के अंतर पर की गई दो रीडिंग में स्टेटमेंट इंतज़ार करते मिलें, **PostgreSQL कनेक्शन** अपनी सीमा के पास होता है और मास्टर एडमिन को एक ईमेल मिलता है। जो पूल भरा है पर जिसमें कुछ इंतज़ार नहीं कर रहा, वह ठीक है। `config.env` में `PGBOUNCER_DEFAULT_POOL_SIZE` बढ़ाएँ, `PGBOUNCER_MAX_DB_CONNECTIONS` (डिफ़ॉल्ट रूप से 450) और `POSTGRES_MAX_CONNECTIONS` (डिफ़ॉल्ट रूप से 500) के भीतर, ज़रूरत हो तो उन्हें भी बढ़ाते हुए, और `npm start` चलाएँ। या PostgreSQL को ज़्यादा CPU दें, ताकि हर स्टेटमेंट अपना कनेक्शन कम समय तक रखे।

`npm start` और `npm run update` के दौरान ओवरले और उसकी प्रोफ़ाइल चालू रखने के लिए, उन्हें `config.env` में सेट करें: `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml`, और `COMPOSE_PROFILES` आपकी चलाई प्रोफ़ाइल के साथ, जैसे `worker,pgbouncer`। `config.example.env` ओवरले की पढ़ी जाने वाली हर सेटिंग की सूची देती है।

To know whether a server needs the overlay, open **Admin Dashboard → OneUptime Health → Capacity**. Under **Capacity plan**, it holds the telemetry the server took over the last 30 days to the [starting tiers](/docs/installation/sizing#शुरुआती-स्तर), and prints the `config.env` lines that run the `medium` profile's tiers, merged with the files and profiles `config.env` already names, then `npm start`.

## OneUptime का डेटा उसकी अपनी डिस्क पर रखें

PostgreSQL, ClickHouse, Valkey और ClamAV अपना डेटा Docker वॉल्यूम में, Docker के डेटा रूट के नीचे रखते हैं: `/var/lib/docker`, अगर आप उसे कहीं और नहीं ले गए हैं। ज़्यादातर क्लाउड सर्वर पर वह छोटी सिस्टम डिस्क पर होता है, तब भी जब डेटा के लिए कोई बड़ी डिस्क जुड़ी हो, इसलिए OneUptime सिस्टम डिस्क भर देता है और बड़ी डिस्क ख़ाली छोड़ देता है। जब Docker का डेटा रूट 100 GB से छोटी डिस्क पर हो और कोई बड़ी डिस्क माउंट हो, तो `npm start` चेतावनी देता है, और जब उसकी डिस्क का पाँचवें हिस्से से कम ख़ाली हो, तो `npm start` और `npm run doctor` चेतावनी देते हैं। यह देखने के लिए कि Docker अपना डेटा कहाँ रखता है, और उस डिस्क पर कितनी जगह है:

```bash
df -h "$(docker info --format '{{.DockerRootDir}}')"
```

ये चरण Docker के डेटा रूट को, और उसके साथ OneUptime के डेटा को, `/data` पर माउंट की गई डिस्क पर ले जाते हैं: उसकी जगह अपनी डिस्क का माउंट पॉइंट लिखें। पहले चरण से लेकर फिर से शुरू होने तक OneUptime बंद रहता है, और डेटा जितना ज़्यादा हो, कॉपी में उतना ज़्यादा समय लगता है। अगर Docker containerd इमेज स्टोर इस्तेमाल करता है, तो इमेज सिस्टम डिस्क पर `/var/lib/containerd` में रहती हैं: OneUptime का डेटा फिर भी नई डिस्क पर चला जाता है। नए सर्वर पर कॉपी करने को कुछ नहीं होता: पहले `npm start` से पहले, तीसरे चरण के अनुसार `data-root` सेट करें, फिर `sudo systemctl restart docker` चलाएँ।

:::steps
### OneUptime और Docker रोकें

`oneuptime` फ़ोल्डर में:

```bash
npm stop
sudo systemctl stop docker docker.socket
```

### Docker का डेटा डिस्क पर कॉपी करें

```bash
sudo mkdir -p /data/docker
sudo rsync -aHAX --numeric-ids /var/lib/docker/ /data/docker/
sudo mv /var/lib/docker /var/lib/docker.old
```

`rsync` हर फ़ाइल का मालिक और अनुमतियाँ बनाए रखता है: अगर सर्वर पर यह नहीं है, तो पहले इसे इंस्टॉल करें। पुराना डेटा रूट, नया नाम पाकर, तब तक रहता है जब तक OneUptime नए से नहीं चलने लगता।

### Docker को उसकी ओर करें

`/etc/docker/daemon.json` में `data-root` सेट करें। अगर फ़ाइल नहीं है, तो इसके साथ उसे बनाएँ:

```json title="/etc/docker/daemon.json"
{
  "data-root": "/data/docker"
}
```

अगर है, तो `data-root` वाली पंक्ति उसके ब्रेसेस के भीतर जोड़ें, उसके और उससे पहले वाली पंक्ति के बीच एक कॉमा के साथ।

### Docker और OneUptime शुरू करें

```bash
sudo systemctl start docker
docker info --format '{{.DockerRootDir}}'
npm start
```

दूसरा कमांड `/data/docker` दिखाता है। अगर Docker या OneUptime शुरू नहीं होता, तो चीज़ें पहले जैसी कर दें: `sudo systemctl stop docker docker.socket` चलाएँ, `/etc/docker/daemon.json` से `data-root` वाली पंक्ति हटाएँ, `sudo mv /var/lib/docker.old /var/lib/docker` और `sudo systemctl start docker` चलाएँ, फिर `npm start`।

### पुरानी कॉपी हटाएँ

जब OneUptime आपके मॉनिटर, घटनाएं और टेलीमेट्री पहले की तरह दिखाने लगे:

```bash
sudo rm -rf /var/lib/docker.old
```
:::

### डिस्क बढ़ाएँ

जब वह डिस्क भर जाती है जिस पर Docker अपना डेटा रखता है, तो क्लाउड सर्वर OneUptime के चलते-चलते उसे उसी जगह बढ़ा सकता है। अपने प्रदाता के कंसोल में डिस्क बड़ी करें, फिर सर्वर पर उसका पार्टीशन और उसका फ़ाइल सिस्टम बढ़ाएँ। यह देखने के लिए कि वे कौन-से हैं:

```bash
df -hT "$(docker info --format '{{.DockerRootDir}}')"
lsblk
```

`/dev/nvme0n1` के पार्टीशन 1 पर ext4 फ़ाइल सिस्टम के लिए:

```bash
sudo growpart /dev/nvme0n1 1
sudo resize2fs /dev/nvme0n1p1
```

XFS के लिए, इसके बजाय फ़ाइल सिस्टम को `sudo xfs_growfs` और उसके माउंट पॉइंट से बढ़ाएँ, जैसे `sudo xfs_growfs /`। बिना पार्टीशन वाली डिस्क में सिर्फ़ फ़ाइल सिस्टम बढ़ाना होता है। LVM के साथ, पार्टीशन बढ़ाएँ, फिर फ़िज़िकल वॉल्यूम, और फ़ाइल सिस्टम के साथ लॉजिकल वॉल्यूम, जैसे `sudo pvresize /dev/sda2` और `sudo lvextend -r -l +100%FREE /dev/mapper/rl-root`। `growpart` `cloud-guest-utils` पैकेज के साथ आता है (RHEL-आधारित सिस्टम पर `cloud-utils-growpart`)।

## Run everyday operations

`./oneuptime`, in the folder OneUptime is installed in, runs the everyday operations of a Docker Compose installation. Each one acts on this installation's Compose project only: no command stops or removes the containers, images or volumes of anything else on the server.

```bash
./oneuptime start              # start OneUptime with config.env
./oneuptime stop               # stop it, and keep its data
./oneuptime restart worker     # restart one service
./oneuptime status             # its containers, then what needs attention
./oneuptime logs app           # the last 100 lines of the app's log
./oneuptime logs app -f        # and follow it
./oneuptime doctor             # check the installation
./oneuptime update             # update to the latest release
./oneuptime backup             # back up its data
./oneuptime help               # every command
```

`logs`, `ps`, `stop` and `restart` need only Docker, so they work on a server without Node.js or npm. The other commands run the same scripts as `npm start`, `npm run update` and the rest, with Node.js and without npm, except `upgrade`, which needs npm as `npm run upgrade` does. The npm scripts still work. Give `npm run logs` the service after `--`, as in `npm run logs -- app`: npm warns that `--services=app` will stop working. When `./oneuptime doctor` runs the doctor, its fixes name `./oneuptime` commands.

### Change the address, HTTPS or products

The installer asks for the address people open OneUptime at, how they connect over HTTPS and which products it runs, but only on a new server. `./oneuptime configure` asks the same questions on an installation you already have. Each question shows the current value from `config.env`, which you keep by pressing Enter. It changes only the settings you changed, then starts OneUptime with them. Docker Compose recreates only the containers whose settings changed.

```bash
./oneuptime configure
```

To give the answers without being asked, as in a script:

```bash
./oneuptime configure --host oneuptime.example.com --https letsencrypt --email ops@example.com --products everything
```

`--https` takes `http`, `letsencrypt` or `proxy` (your own reverse proxy). `--products` takes `everything`, `monitoring-and-status-pages` or `incident-response`. Add `--no-restart` to change `config.env` without starting OneUptime.

To read or change one setting, then start OneUptime with it:

```bash
./oneuptime config get HOST
./oneuptime config set SERVER_PRODUCTS monitoring-and-status-pages
./oneuptime start
```

`config set` says which services read the setting, which `./oneuptime start` recreates with it. It refuses a name that no part of OneUptime reads, and names the setting you probably meant.

### Start OneUptime when the server boots

```bash
./oneuptime enable-boot
```

This makes systemd start Docker when the server boots. Docker then starts OneUptime's containers again.

## OneUptime अपडेट करें

पहले बैकअप लें, फिर चलाएँ:

```bash
git checkout release
npm run update
```

`npm run update` `config.example.env` की नई सेटिंग्स आपके `config.env` में जोड़ता है (आपके अपने मान बने रहते हैं), नई इमेज लाता है और OneUptime को फिर से शुरू करता है। `npm start` की तरह, यह **OneUptime is up!** के साथ ख़त्म होता है।

नई सेटिंग्स `config.env` के अंत में, रिलीज़ का नाम बताने वाली एक पंक्ति के नीचे जाती हैं, हर एक `config.example.env` की उस टिप्पणी के साथ जो उसे समझाती है, और `npm run update` उनके नाम छापता है। जिस सेटिंग को अब कोई रिलीज़ नहीं पढ़ती, वह अपनी जगह रहती है: `npm run update` उसका नाम बताता है, ताकि आप उसकी पंक्ति हटा सकें।

दोबारा शुरू होते समय Docker ऐप को रुकने के लिए एक मिनट देता है। ऐप इस समय में चल रहे बैकग्राउंड जॉब पूरे करता है और अपने पास रखा डेटा सहेजता है। जो जॉब उस मिनट के अंत के पास भी चल रहा हो, वह रोक दिया जाता है, और क्यू उसे कुछ मिनट बाद फिर से शुरू करता है।

नई रिलीज़ के डेटाबेस माइग्रेशन ऐप के शुरू होते समय, उसके जवाब देने से पहले चलते हैं। ज़्यादातर में कुछ सेकंड लगते हैं। कोई माइग्रेशन जो किसी बड़ी टेबल पर इंडेक्स बनाता है, या किसी लॉक का इंतज़ार करता है, कई मिनट ले सकता है। Docker ऐप को तैयार होने के लिए 20 मिनट देता है, और उसके तैयार होते ही `ingress`, `probe-1` और `global-runner` शुरू करता है। इस बीच `npm run doctor` चल रहे माइग्रेशन का नाम ऐप की आख़िरी पंक्तियों के साथ बताता है, और ऐप का `/status/ready` `503` देता है, साथ में उसका नाम और वह कब से चल रहा है। उसे पूरा होने दें: ऐप को फिर से शुरू करने से माइग्रेशन वापस हो जाता है, और अगली शुरुआत उसे फिर से चलाती है। अगर माइग्रेशन में 20 मिनट से ज़्यादा लगते हैं, तो `npm run update` `dependency failed to start` के साथ रुक जाता है, और doctor बताता है कि कौन-सा अब भी चल रहा है। उसके पूरा होने पर बाकी सब शुरू करने के लिए `npm start` चलाएँ।

इमेज लाने से पहले `npm run update` जाँचता है कि जिस डिस्क पर Docker अपनी इमेज रखता है, उस पर नई इमेज के लिए जगह है: लगभग उतनी, जितनी अभी चल रही OneUptime इमेज लेती हैं, और उसके ऊपर डेटाबेस के लिए 2 GB। जगह कम हो, तो यह कुछ भी बदलने से पहले रुक जाता है और बताता है कि कितनी जगह ख़ाली करनी है; `ONEUPTIME_SKIP_DISK_CHECK=true npm run update` फिर भी अपडेट करता है। नई रिलीज़ चल जाने के बाद यह पिछली रिलीज़ की वे इमेज हटा देता है जिन्हें कोई कंटेनर इस्तेमाल नहीं करता, ताकि हर अपडेट के साथ डिस्क भरती न जाए। यह केवल OneUptime की इमेज और वे इमेज हटाता है जिन्हें इस इंस्टॉलेशन ने चलाया था, कभी ऐसी इमेज नहीं जिसे कोई कंटेनर इस्तेमाल करता हो, और कभी कोई वॉल्यूम नहीं। उन्हें रखने के लिए `npm run update -- --keep-old-images` चलाएँ, या `config.env` में `ONEUPTIME_KEEP_OLD_IMAGES=true` सेट करें। `npm run cleanup` जब भी आप उसे चलाएँ, उन्हें हटा देता है।

Before it changes anything, `npm run update` asks whether to run `npm run backup`. With the Enterprise Edition's backups set up and scheduled backups on, it has the app that runs back PostgreSQL up instead, when the new release has database migrations to run, and waits for that backup: when it fails, the update stops with its error and changes nothing. With `npm run backup` scheduled every night and nobody at the terminal to answer, as in a cron job, it runs `npm run backup` first, unless the new release has no migration to run. `ONEUPTIME_SKIP_BACKUP=true npm run update` takes no backup at all, and `SKIP_PRE_UPGRADE_BACKUP=true npm run update` none of the Enterprise Edition's.

`npm run upgrade` does all of this, and more: it stops before it changes anything when `npm run doctor` finds something to fix, applies the new release's migrations while the release that runs still serves, so status pages keep answering, and says afterwards what came and what went. See [Upgrade with one command](/docs/installation/upgrading#upgrade-with-one-command).

नए मेजर संस्करण पर जाने (उदाहरण के लिए 13 से 14) में ज़्यादा काम लग सकता है: शुरू करने से पहले [OneUptime अपग्रेड करना](/docs/installation/upgrading) पढ़ें।

`config.env` में `APP_TAG=release` हमेशा Community Edition की नवीनतम रिलीज़ लाता है। किसी एक संस्करण पर रहने के लिए `APP_TAG` को उसके नंबर पर सेट करें, जैसे `14.0.22`। Enterprise Edition के लिए टैग `enterprise-release` और `enterprise-14.0.22` हैं।

इसके बजाय स्टेबल चैनल का पालन करने के लिए `APP_TAG=stable` (Enterprise Edition के लिए `enterprise-stable`) सेट करें और `npm run update` चलाएँ: तब यह फ़ोल्डर `stable` ब्रांच का पालन करता है, जिसमें वह सबसे नई रिलीज़ होती है जो बिना किसी फ़िक्स रिलीज़ के एक हफ़्ते से उपलब्ध है। [रिलीज़ चैनल](/docs/installation/upgrading#रिलीज़-चैनल) में और जानकारी है।

किसी एक रिलीज़ पर जाकर वहीं रहने के लिए `ONEUPTIME_UPDATE_TO=18.3.0 npm run update` चलाएँ: यह उस रिलीज़ की फ़ाइलें चेकआउट करता है और `APP_TAG` को उस पर सेट करता है, ताकि रिलीज़ की इमेज उसकी अपनी फ़ाइलों के साथ चलें। जब अपडेट कोई मेजर संस्करण छोड़ देता, तो `npm run update` कुछ भी बदलने से पहले रुक जाता है, और हर मेजर संस्करण के लिए बारी-बारी से यही कमांड छापता है।

On a server with no internet access, `npm run update` takes the release from a bundle that `air-gap.sh` saved on a machine that reaches GitHub and Docker Hub: `ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.103 npm run update` checks it, loads its images and moves the files to it, with no `docker compose pull`. When `npm run update` cannot reach GitHub and has no bundle, it says so and changes nothing. `IMAGE_REGISTRY` in `config.env` pulls every image from your own registry instead of Docker Hub. See [Docker Compose without internet access](/docs/installation/air-gapped#docker-compose).

जो सेटिंग अब भी उस डिफ़ॉल्ट पर है जिसे बाद की किसी रिलीज़ ने जान-बूझकर बदला, वह आपका अपना मान नहीं है: `npm run update` नया डिफ़ॉल्ट सेट करता है, या जहाँ नया डिफ़ॉल्ट OneUptime का काम बदलता है, वहाँ बताता है कि क्या बदला, जैसा [सेटिंग्स जिनका डिफ़ॉल्ट बदला](/docs/installation/upgrading#सेटिंग्स-जिनका-डिफ़ॉल्ट-बदला) में सूचीबद्ध है। `config.env` में `ONEUPTIME_KEEP_OLD_DEFAULTS` उन सेटिंग्स को बनाए रखता है जिनके नाम वह देता है।

कुछ भी बैकअप करने या कोई इमेज लाने से पहले, `npm run update` चल रही रिलीज़ और जिस रिलीज़ पर वह जा रहा है, उनके बीच के ब्रेकिंग बदलावों की सूची देता है, हर रिलीज़ के नोट्स में दिए शीर्षक के साथ, और टर्मिनल पर पूछता है कि आगे बढ़ना है या नहीं, जैसा [रिलीज़ के बीच ब्रेकिंग बदलाव](/docs/installation/upgrading#रिलीज़-के-बीच-ब्रेकिंग-बदलाव) में बताया गया है।

### PostgreSQL को नए मेजर संस्करण पर ले जाएँ

नया इंस्टॉल PostgreSQL 17 चलाता है: PostgreSQL के पहली बार शुरू होने से पहले `npm start` `config.env` में `POSTGRES_VERSION=17` सेट करता है। जिस इंस्टॉल की `config.env` में `POSTGRES_VERSION` नहीं है, जैसे इससे पहले बना हर इंस्टॉल, वह PostgreSQL 15 चलाता है, जिसका जीवनकाल 11 नवंबर 2027 को ख़त्म होता है: OneUptime स्वास्थ्य उस दिन से छह महीने पहले से चेतावनी देता है। PostgreSQL किसी दूसरे मेजर संस्करण के बनाए डेटा पर शुरू नहीं होता, इसलिए नई इमेज काफ़ी नहीं है: डेटा एक डंप और एक रीस्टोर से जाता है, जो `npm run upgrade-postgres` करता है। पहले बैकअप लें, फिर इसे `oneuptime` फ़ोल्डर में चलाएँ:

```bash
npm run backup
npm run upgrade-postgres
```

यह OneUptime को रोकता है, PostgreSQL 15 से डेटाबेस का डंप बैकअप फ़ोल्डर में लेता है, एक नए वॉल्यूम `oneuptime_postgres-17` पर PostgreSQL 17 शुरू करता है, डंप को उसमें रीस्टोर करता है और दोनों तरफ़ हर टेबल की पंक्तियाँ गिनता है। जब वे मेल खाती हैं, तो यह `config.env` में `POSTGRES_VERSION=17` और `POSTGRES_VOLUME=postgres-17` सेट करता है और OneUptime को PostgreSQL 17 पर शुरू करता है। जब कोई चरण विफल होता है, तो यह नया वॉल्यूम हटा देता है और OneUptime को फिर से PostgreSQL 15 और `oneuptime_postgres` वॉल्यूम पर शुरू करता है, जिनमें आपका डेटा पहले जैसा रहता है।

- इसके चलने के दौरान OneUptime बंद रहता है, उतनी देर जितनी डंप और रीस्टोर में लगती है।
- डिस्क पर डंप के लिए और डेटाबेस की दूसरी कॉपी के लिए जगह चाहिए।
- जिस सर्वर से Docker Hub तक नहीं पहुँचा जा सकता, उस पर पहले `docker load` से `postgres:17` इमेज लोड करें।
- आपके अपने PostgreSQL (`DATABASE_HOST`) के साथ, यह कुछ नहीं बदलता: अपने PostgreSQL को उसके प्रदाता के बताए तरीके से अपग्रेड करें।
- स्टैंडअलोन त्वरित शुरुआत में `npm run upgrade-postgres` नहीं है: `compose.quickstart.yml` PostgreSQL 15 चलाती है।

`oneuptime_postgres` वॉल्यूम और डंप बने रहते हैं। जब OneUptime PostgreSQL 17 पर ठीक चलने लगे, तो `docker volume rm oneuptime_postgres` से वॉल्यूम हटा दें। इस बदलाव के बाद, `npm run rollback` या `ONEUPTIME_UPDATE_TO` से `POSTGRES_VERSION` से पहले की किसी रिलीज़ पर लौटना, कुछ बदले बिना रुक जाता है: वह रिलीज़ पुराने वॉल्यूम पर PostgreSQL 15 शुरू करती, उसके बिना जो तब से लिखा गया।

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

`npm run upgrade-postgres` के बाद, PostgreSQL का डेटा `oneuptime_postgres-17` वॉल्यूम में होता है, और `oneuptime_postgres` बदलाव से पहले का डेटा तब तक रखता है जब तक आप उसे हटा न दें।

## स्टैंडअलोन त्वरित शुरुआत चलाना

ये चरण [स्टैंडअलोन त्वरित शुरुआत](#स्टैंडअलोन-त्वरित-शुरुआत-न-क्लोन-न-nodejs) के लिए हैं। इन्हें उस फ़ोल्डर में चलाएँ जिसमें `compose.quickstart.yml` है। इसे रोकने के लिए `docker compose -f compose.quickstart.yml down` चलाएँ: इसका डेटा इसके वॉल्यूम में रहता है, जब तक आप `--volumes` न जोड़ें, जो उसे हमेशा के लिए मिटा देता है।

### त्वरित शुरुआत अपडेट करें

पहले बैकअप लें। फिर दोनों फ़ाइलें उसी फ़ोल्डर में फिर से डाउनलोड करें, जहाँ आपकी `.env` रहती है, नई इमेज लाएँ और उन्हें शुरू करें:

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml pull
docker compose -f compose.quickstart.yml up -d
```

फ़ाइल हर बार डाउनलोड करें: उसमें हर रिलीज़ की सेटिंग्स और उनके डिफ़ॉल्ट होते हैं, जिनकी नई इमेज को ज़रूरत है। नए मेजर संस्करण पर जाने से पहले [OneUptime अपग्रेड करना](/docs/installation/upgrading) पढ़ें।

`npm run update` की तरह, नई रिलीज़ के डेटाबेस माइग्रेशन ऐप के शुरू होते समय चलते हैं: `up -d` उनके लिए 20 मिनट तक इंतज़ार करता है, और ऐप के तैयार होते ही `ingress`, `probe-1` और `global-runner` शुरू करता है। अगर यह `dependency failed to start` के साथ रुक जाए, जबकि `docker compose -f compose.quickstart.yml logs app` अब भी `Still applying` कहता हो, तो माइग्रेशन पूरा होने दें, फिर `docker compose -f compose.quickstart.yml up -d` फिर से चलाएँ।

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

कुंजियाँ PostgreSQL बनने से पहले वापस आ जाती हैं, इसलिए वह पुराने डेटाबेस पासवर्ड के साथ बनता है, और OneUptime वह पढ़ पाता है जो पुराने सर्वर ने एन्क्रिप्ट किया था, आपका SMTP पासवर्ड भी। बैकअप OneUptime के उसी संस्करण पर रीस्टोर होता है जिसने उसे बनाया, या किसी नए संस्करण पर। जो त्वरित शुरुआत पहले शुरू हो चुकी है, उसमें रीस्टोर करने के लिए पहले `docker compose -f compose.quickstart.yml down --volumes` से उसका डेटा मिटाएँ।

## अपना इंस्टॉलेशन जाँचें

जब कुछ काम न करे, तो `oneuptime` फ़ोल्डर में doctor चलाएँ:

```bash
npm run doctor
```

यह बताता है कि क्या गड़बड़ है, सबसे गंभीर पहले, हर पंक्ति के साथ सटीक सुधार, और आख़िर में **Everything looks right.** या ठीक करने लायक बातों की गिनती लिखता है। यह हर कंटेनर जाँचता है और जो नहीं चल रहा उसके लॉग की आख़िरी पंक्तियाँ दिखाता है, साथ ही `config.env`, क्या `HOST` इस सर्वर तक पहुँचता है और क्या उसके आगे लगा प्रॉक्सी होस्ट नाम और `X-Forwarded-Proto` आगे भेजता है, `PROVISION_SSL` चालू होने पर प्रमाणपत्र, और ख़ाली डिस्क जगह भी जाँचता है। यह OneUptime से भी पूछता है कि वह अपने बारे में क्या देखता है: PostgreSQL, ClickHouse और Valkey, माइग्रेशन, क्यू, वह टेलीमेट्री जो उसने स्वीकार की और फिर खो दी, और पिछले दिन में वे समय जब वह कुछ प्राप्त नहीं कर रहा था, वह टेलीमेट्री जिसे वह अभी मना कर रहा है क्योंकि उसकी क्यू में बहुत कुछ इंतज़ार कर रहा है, क्या PostgreSQL, ClickHouse और Valkey की घड़ियाँ उसकी अपनी घड़ी से मेल खाती हैं, संस्करण, और सर्वर के सेटअप चरण, जैसे ईमेल और प्रोब। OneUptime की कोई जाँच जो चल नहीं सकी, उसे कभी पास नहीं गिना जाता: जिसका अपना पढ़ना विफल हुआ, जैसे कोई क्वेरी जिसका समय ख़त्म हो गया, वह कारण के साथ ! से चिह्नित होती है, और जब तक कोई जाँच चल नहीं सकी, doctor अंत में बताता है कि सर्वर की कितनी जाँचों को कुछ नहीं मिला और कितनी चल नहीं सकीं, कभी **Everything looks right.** नहीं। इनमें से हर जाँच को कुछ सेकंड मिलते हैं, ताकि OneUptime उन 10 सेकंड के भीतर जवाब दे जितनी देर doctor इंतज़ार करता है: जो डेटाबेस कनेक्शन लेता है पर समय पर जवाब नहीं देता, वह बहुत धीमा होने के कारण ✗ से चिह्नित होता है, और जिस जाँच का समय ख़त्म हो गया, वह न चल पाने वाली जाँच के रूप में ! से चिह्नित होती है। जब OneUptime doctor को बिल्कुल जवाब नहीं देता, जैसे जब कोई डेटाबेस अटक जाता है, तो वह भी ✗ से चिह्नित होता है, ऐप का लॉग दिखाने वाले कमांड के साथ। • से चिह्नित पंक्तियाँ जानने लायक हैं, पर कोई गड़बड़ी नहीं, और गिनी नहीं जातीं: इस सर्वर पर कौन-से उत्पाद बंद हैं और यह कहाँ तय किया गया, और वे जाँचें जो इसलिए नहीं चल सकीं क्योंकि उन्हें चाहिए डेटाबेस जवाब नहीं देता। `SERVER_PRODUCTS` में ऐसा नाम जिसे OneUptime नहीं पहचानता, ! से चिह्नित होता है, ताकि आप उसे देख लें। `npm start` भी इन्हीं जाँचों के साथ ख़त्म होता है और सिर्फ़ वही बताता है जिस पर ध्यान देना है। जब Docker बूट पर शुरू नहीं होता, जिससे रीबूट के बाद OneUptime फिर से चालू नहीं होता, तो doctor चेतावनी भी देता है, और जिस सर्वर पर वह यह नहीं बता सकता, उसे • से चिह्नित करता है।

जब कोई शुरुआत विफल होती है, क्योंकि Docker Compose कोई कंटेनर शुरू नहीं कर सका या OneUptime ने समय पर जवाब नहीं दिया, तो `npm start` रुकने से पहले doctor चलाता है: स्क्रीन पर आख़िरी चीज़ वह होती है जो गड़बड़ है, सुधार के साथ। यह फिर भी एक त्रुटि के साथ ख़त्म होता है, ताकि `npm start` चलाने वाली स्क्रिप्ट भी रुक जाए। `npm run update` `npm start` के साथ ख़त्म होता है, इसलिए अपडेट पर भी यही लागू होता है।

जब OneUptime तैयार नहीं होता, तो doctor ऐप से उसके कंटेनर के भीतर से पूछता है कि वह अपने बारे में क्या देखता है, ताकि जवाब ingress पर निर्भर न रहे। जब ऐप नहीं चल रहा होता, तो इसके बजाय वह हर डेटाबेस को उसके अपने कंटेनर से जाँचता है: क्या PostgreSQL `config.env` का `DATABASE_PASSWORD` स्वीकार करता है, और अगर नहीं तो क्यों, क्या Valkey जवाब देता है और वह कितना भरा है, और क्या ClickHouse जवाब देता है।

ख़ाली डिस्क वहाँ जाँची जाती है जहाँ Docker अपनी इमेज रखता है, और हर डेटाबेस के कंटेनर के भीतर से उस डिस्क पर भी जिस पर उसका वॉल्यूम है, इसलिए किसी दूसरी डिस्क पर रखा वॉल्यूम और Docker Desktop की वर्चुअल मशीन भी जाँची जाती है। जब कोई डिस्क लगभग भर जाती है, तो सुधार `npm run cleanup` है, जो OneUptime की पिछली रिलीज़ की वे इमेज हटाता है जिन्हें कोई कंटेनर इस्तेमाल नहीं करता, और कभी कोई वॉल्यूम नहीं।

जो सेवा अभी चल रही है, वह रात में रुककर फिर से शुरू हुई हो सकती है। जब कोई कंटेनर पिछले 24 घंटों में फिर से शुरू हुआ हो, तो doctor बताता है कि कितनी बार, वह पिछली बार कब शुरू हुआ और उसका पिछला रन कैसे ख़त्म हुआ, उससे पहले के मिनट में छापी गई पंक्तियों के साथ। जब उसे मेमोरी ख़त्म होने के कारण बंद किया गया हो, तो वह `config.env` की वह सेटिंग बताता है जो उसकी मेमोरी तय करती है। जो सेवा अपने कंटेनर की मेमोरी सीमा का 90% से ज़्यादा इस्तेमाल करती है, वह भी देखने लायक है, उसे बंद किए जाने से पहले।

OneUptime की अपनी सेवाएँ - ऐप, प्रोब, Runner और ingress - सभी को एक ही रिलीज़ चलानी चाहिए। जब ऐसा नहीं होता, जैसे कोई प्रोब जो `npm run pull` से पहले की इमेज पर रह गया, या कोई `docker-compose.override.yml` जो किसी एक सेवा को अपनी अलग इमेज देती है, तो doctor हर एक की चलाई इमेज, रिलीज़ और इमेज ID की सूची देता है, और बताता है कि क्या `npm start` उन्हें ठीक कर देता है। जब Docker Compose उनमें से किसी को उसकी चल रही इमेज के अलावा किसी दूसरी इमेज पर शुरू करता, तब भी यह बताता है: ऐसी इमेज जो उसके शुरू होने के बाद लाई गई, या `config.env` में कोई दूसरा `APP_TAG`।

हर सेवा की हाल की त्रुटियाँ भी, सेवा के नाम के साथ, देखने के लिए:

```bash
npm run doctor -- --logs
```

यह पिछले एक घंटे की त्रुटियाँ दिखाता है, हर एक अपने समय के साथ। और पीछे तक पढ़ने के लिए बताएँ कि कितना पीछे, जैसे `--since 6h` या `--since 2d`, या कोई तारीख़, जैसे `--since 2026-12-01`। OneUptime का जो त्रुटि संदेश कोई संदर्भ देता है, वह उसे ढूँढने वाला कमांड भी बताता है, जिसमें संदर्भ पहले से भरा होता है। वह कमांड हर वह पंक्ति छापता है जिसमें वह संदर्भ है, साथ में उसकी सेवा की ठीक पहले और ठीक बाद की लॉग पंक्तियाँ, पिछले 24 घंटों में से, जब तक `--since` कुछ और न कहे:

```bash
npm run doctor -- --logs --reference 1a2b3c4d
```

doctor को वे सुधार करने देने के लिए जो वह सुरक्षित रूप से कर सकता है, उसे `--fix` के साथ चलाएँ:

```bash
npm run doctor -- --fix
```

पहले यह `config.env` को वैसे ठीक करता है जैसे `npm start` करता: जो कुंजी या डेटास्टोर पासवर्ड अब भी `config.example.env` के प्लेसहोल्डर पर है, उसे अपना एक रैंडम मान मिलता है। यह पुरानी फ़ाइल को `config.env.bak-<date>-<time>` के रूप में रखता है और नई फ़ाइल पूरी लिखता है या बिल्कुल नहीं, ताकि भरी हुई डिस्क उसे कभी आधी लिखी न छोड़े। अपनी जाँचों के बाद यह हर वह दूसरा सुधार बताता है जो वह कर सकता है, उसके कमांड के साथ, और उसे सिर्फ़ तब करता है जब आप हाँ कहते हैं:

- कोई सेवा शुरू करना जो रुक गई है, या जिसका कोई कंटेनर नहीं है;
- उन सेवाओं को फिर से बनाना जो `config.env` में उसका बदला कोई मान इस्तेमाल करती हैं;
- साथ आने वाले प्रोब को ingress की ओर करना, जब वे किसी ऐसे पोर्ट को कॉल करते हैं जिस पर वह प्रकाशित नहीं है;
- जब कोई डिस्क लगभग भर जाए, तो OneUptime के पिछले संस्करणों की वे इमेज हटाना जिन्हें कोई कंटेनर इस्तेमाल नहीं करता।

In a script, `npm run doctor -- --fix --yes` makes them all without asking. `--fix` never changes `DATABASE_PASSWORD`, `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, `HOST`, `PROVISION_SSL` or `SERVER_PRODUCTS`, never removes a volume or any data, never runs, skips or undoes a migration, never moves OneUptime to an older version, and never switches to or from the low-RAM profile. For those it says what to do.

जब ✗ से चिह्नित किसी चीज़ को ठीक करना हो, तो यह कोड `1` के साथ ख़त्म होता है, ताकि कोई स्क्रिप्ट इसे चला सके। Admin Dashboard **OneUptime स्वास्थ्य** के सबसे ऊपर दिखाता है कि OneUptime अपने बारे में क्या देखता है, और Kubernetes पर `HelmChart/Public/diagnose.sh` इसे छापता है, फिर लोग जो पता खोलते हैं उसे और उसके प्रमाणपत्र को भी जाँचता है। OneUptime अपने लॉग में जो हर पंक्ति लिखता है, वह उसके लिखे जाने के समय (UTC में) और उसके लेवल से शुरू होती है। किसी अनुरोध का जवाब देते समय लिखी गई पंक्ति में उस अनुरोध का संदर्भ भी होता है, वही जो त्रुटि संदेश उस व्यक्ति को दिखाता है जिसका अनुरोध विफल हुआ: उस अनुरोध की हर पंक्ति ढूँढने के लिए लॉग में उसे खोजें।

### इसे स्क्रिप्ट से पढ़ें

किसी स्क्रिप्ट, शेड्यूल की गई जाँच या सपोर्ट टिकट के लिए, doctor अपना रन एक JSON दस्तावेज़ के रूप में छापता है, और उसी कोड के साथ ख़त्म होता है जिसके साथ वह इसके बिना ख़त्म होता:

```bash
npm run --silent doctor -- --json
```

`--silent` npm की अपनी शुरुआती पंक्तियाँ आउटपुट से बाहर रखता है। दस्तावेज़ `oneuptime` फ़ोल्डर की `Scripts/Install/DoctorReport.schema.json` का पालन करता है:

| फ़ील्ड | इसमें क्या होता है |
| --- | --- |
| `schemaVersion` | `1`। |
| `tool` | `npm-run-doctor`, Kubernetes पर `diagnose.sh` के लिए `diagnose-sh`, या स्टैंडअलोन त्वरित शुरुआत के doctor के लिए `quickstart-doctor`। |
| `version` | वह संस्करण जो OneUptime ने कहा कि वह चलाता है, या जवाब न देने पर `null`। |
| `checkedAt` | doctor कब चला, UTC में। |
| `target` | उसने क्या जाँचा: `kind` (`docker-compose`, `docker-compose-quickstart` या `kubernetes`), फ़ोल्डर और `HOST` के साथ, या कॉन्टेक्स्ट, नेमस्पेस, रिलीज़ और होस्ट के साथ। |
| `findings` | हर निष्कर्ष: उसका `id`, उसका `level` (`fix`, `warn`, `note` या `ok`), उसका `source` (`server` उसके लिए जो OneUptime ने अपने बारे में पाया, `host` doctor की अपनी जाँचों के लिए), उसका `component`, उसका `title`, उसका `fix` (या `null`) और उसका `details`। |
| `skipped` | हर जाँच जो चल नहीं सकी, कारण के साथ: उसका `id`, `source`, `component`, `title` और `fix`। |
| `summary` | वह पंक्ति जिसके साथ doctor ख़त्म होता है। |
| `exitCode` | `0`, `1` या `2`: वह कोड जिसके साथ वह ख़त्म होता है। |

हर निष्कर्ष का `id`, जैसे `disk-low` या `setup-email`, एक संस्करण से दूसरे संस्करण तक वही रहता है, उसके शब्द चाहे जो कहें, इसलिए उसी से मिलान करें, कभी `title` से नहीं। OneUptime के अपने निष्कर्ष वही id रखते हैं जो OneUptime उन्हें देता है। जब तक `schemaVersion` `1` है, फ़ील्ड और id जोड़े जा सकते हैं, और किसी का नाम नहीं बदला जाता या उसे हटाया नहीं जाता।

ऐसे cron job के लिए जो सिर्फ़ कुछ गड़बड़ होने पर मेल भेजे:

```bash
npm run --silent doctor -- --quiet
```

It prints nothing when all is well, and otherwise what needs attention, worst first, each with its fix. `--fix` does not run with `--json` or `--quiet`, as it asks before each fix, nor does `--bundle`, whose archive holds the report they do not print. On Kubernetes, `diagnose.sh --json` and `diagnose.sh --quiet` do the same, and on the standalone quickstart its doctor does, with `-T` so Docker Compose gives it no terminal: `docker compose -f compose.quickstart.yml run --rm -T doctor --json`.

## OneUptime पर बाहर से नज़र रखें

जब OneUptime का ईमेल, उसके प्रोब या उसके डेटाबेस विफल होते हैं, तो वह अपने मास्टर एडमिन को बताता है, पर अंदर से बताता है। जब सर्वर रुक जाता है, या PostgreSQL, Valkey या बैकग्राउंड वर्कर रुक जाते हैं, तो अंदर का कुछ भी किसी को नहीं बता सकता। इसलिए उस पर कहीं और से भी नज़र रखें: OneUptime Cloud से, किसी दूसरे OneUptime से, या किसी भी अपटाइम सेवा से।

### हार्टबीट भेजें

हार्टबीट एक अनुरोध है जो OneUptime ठीक रहते हुए हर मिनट भेजता है: PostgreSQL, ClickHouse और Valkey जवाब देते हैं, और कोई सर्वर उसके बैकग्राउंड जॉब लेता है। जब इनमें से कोई भी रुकता है, तो अनुरोध भी रुक जाते हैं, और जो उन पर नज़र रखता है, उसे बताया जाता है।

1. OneUptime Cloud या किसी दूसरे OneUptime पर [एक इनकमिंग अनुरोध मॉनिटर बनाएँ](/docs/monitor/incoming-request-monitor#आने-वाले-अनुरोध-मॉनिटर-बनाएं), जो कोई अनुरोध न आने पर ऑफ़लाइन हो जाए, जैसा [पिंग रुकने पर अलर्ट करें](/docs/monitor/incoming-request-monitor#10-मिनट-में-कोई-heartbeat-न-आने-पर-ऑफ़लाइन-चिह्नित-करें-एक-dead-mans-switch) में है। उसका हार्टबीट URL कॉपी करें।
2. URL को `config.env` में डालें:

   ```bash title="config.env"
   SELF_HEARTBEAT_URL=https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
   ```

3. `npm start` चलाएँ।

स्टैंडअलोन त्वरित शुरुआत पर, यही पंक्ति `compose.quickstart.yml` के बगल वाली `.env` फ़ाइल में डालें, और `docker compose -f compose.quickstart.yml up -d` फिर से चलाएँ।

हर अनुरोध एक POST है, जिसमें सिर्फ़ वह OneUptime संस्करण होता है जो सर्वर चलाता है, और कुछ नहीं। Admin Dashboard में **OneUptime स्वास्थ्य** के सबसे ऊपर दिखता है कि आख़िरी अनुरोध कब भेजा गया और URL ने क्या जवाब दिया। `SELF_HEARTBEAT_URL` ख़ाली होने पर OneUptime कोई अनुरोध नहीं भेजता।

अनुरोधों में कोई सीक्रेट हेडर नहीं होता, इसलिए मॉनिटर ऐसे प्रोजेक्ट में बनाएँ जिसमें [हर अनुरोध पर सीक्रेट अनिवार्य करें](/docs/monitor/incoming-request-monitor#हर-अनुरोध-पर-सीक्रेट-अनिवार्य-करें) चालू न हो: जिस प्रोजेक्ट में यह चालू है, वह उन्हें `401` जवाब देता है।

### उसका पता जाँचें

`https://<HOST>/status/health` तब तक `200` देता है जब तक **OneUptime स्वास्थ्य** पर कुछ ठीक करने को न हो, और `503` तब, जब कुछ ठीक करना हो, या जब OneUptime बता न सके। इसे साइन-इन की ज़रूरत नहीं, इसलिए यह `ok`, `degraded` या `unknown` से ज़्यादा कुछ नहीं बताता। इस पर एक HTTP मॉनिटर लगाएँ। एक बार में एक हिस्से पर नज़र रखने के लिए:

| पता | `200` देता है जब तक |
| --- | --- |
| `/status/health` | **OneUptime स्वास्थ्य** पर कुछ ठीक करने को नहीं है। |
| `/status/ready` | ऐप तैयार है, और PostgreSQL और Valkey तक पहुँचता है। |
| `/status/database` | PostgreSQL जवाब देता है। |
| `/status/global-cache` | Valkey जवाब देता है। |
| `/status/analytics-database` | ClickHouse जवाब देता है। |

कोई पता सिर्फ़ तब तक जवाब देता है जब तक सर्वर देता है: जब पूरा सर्वर बंद हो, तो सिर्फ़ हार्टबीट की चुप्पी यह बताती है। दोनों इस्तेमाल करें।

OneUptime के बैकग्राउंड जॉब हर 5 मिनट में जाँचते हैं कि वह अपने बारे में क्या देखता है, और जो पाते हैं उसे 90 दिन तक रखते हैं। **OneUptime स्वास्थ्य** आख़िरी जाँच दिखाता है, साथ में यह कि हर समस्या कब से है और पिछले 24 घंटों में क्या ठीक हुआ, और उसका इतिहास पेज पिछले 30 दिन दिखाता है: हर समस्या कब शुरू हुई, कब ठीक हुई, और हर दिन की उन जाँचों का हिस्सा जिन्हें ठीक करने को कुछ नहीं मिला। इतिहास यह भी दिखाता है कि सर्वर पर क्या बदला: हर `app` या `worker` प्रोसेस जो शुरू हुई, उसके चलाए संस्करण के साथ, हर संस्करण बदलाव, हर माइग्रेशन रन, और सर्वर सेटिंग्स का हर सेव, सेटिंग्स के नामों और उन्हें सेव करने वाले के साथ, कभी उनके मान नहीं। जो समस्या किसी संस्करण बदलाव, सेटिंग बदलाव या माइग्रेशन रन के 2 घंटे के भीतर शुरू हुई, वह उसके साथ दिखाई जाती है। अगर आख़िरी जाँच 15 मिनट से ज़्यादा पुरानी है, तो दोनों पेज यह बताते हैं: जाँचें कि `app` सेवा, या स्केल ओवरले की `worker` सेवा, चल रही है। पेज का फिर से जाँचें बटन, `npm run doctor` और `diagnose.sh` हमेशा तुरंत जाँच करते हैं।

शुरू होते समय ऐप दोबारा शुरू होने के बजाय PostgreSQL, Valkey और ClickHouse का तब तक इंतज़ार करता है जब तक हर एक जवाब न दे। हर बार दोबारा कोशिश करते समय वह अपने लॉग में बताता है कि वह किसका इंतज़ार कर रहा है, क्यों, और क्या जाँचना है। doctor भी यही कारण दिखाता है:

```text
Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 20 s.
```

पंक्ति में बताई गई चीज़ ठीक करें, फिर `npm start` चलाएँ। अगर आप चाहते हैं कि ऐप इसके बजाय कुछ समय बाद रुक जाए, तो `config.env` में `DATASTORE_BOOT_WAIT_TIMEOUT_MS` को मिलीसेकंड में उतने समय पर सेट करें।

ऐसी त्रुटि जिसे ऐप का कोड नहीं पकड़ता, ऐप को रोक देती है, और Docker उसे फिर से शुरू करता है: ऐप नहीं जान सकता कि त्रुटि ने क्या अधूरा छोड़ा। रुकने से पहले ऐप 10 सेकंड तक लेकर वह पूरा करता है जो वह कर सकता है। तब उसके लॉग में एक पंक्ति होती है जो `Uncaught exception` से शुरू होती है और बताती है कि त्रुटि कोड में कहाँ हुई। `npm run doctor -- --logs` उसे दिखाता है। ऐसी त्रुटि के बाद भी ऐप को चलता रखने के लिए `config.env` में `EXIT_ON_UNCAUGHT_EXCEPTION=false` सेट करें।

## समस्या निवारण

`npm run doctor` से शुरू करें: यह नीचे की ज़्यादातर समस्याएँ उनके सुधार के साथ बताता है।

When you ask for help, in a GitHub issue or at [oneuptime.com/support](https://oneuptime.com/support), attach the one archive `npm run doctor -- --bundle` writes in the `oneuptime` folder, `oneuptime-support-<host>-<UTC time>.tar.gz`. It holds what the doctor says, `docker compose ps`, each container's state from `docker inspect`, the last 1,000 lines of each service's log, `config.env` with each secret's value replaced by `[redacted]`, and the versions of OneUptime, Docker and the images; when OneUptime answers, its own support bundle and checks too. It is written while OneUptime is down as well, only you can read it, and it is sent nowhere: you attach it yourself. The logs can still name your users and what they monitor, so read it before you share it.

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
जब `npm start` इस तरह ख़त्म होता है, तो वह doctor चलाता है, और संदेश के नीचे वह छापता है जो doctor को मिलता है: जो सेवा तैयार नहीं है, उसके लॉग की आख़िरी पंक्तियाँ, और सुधार। इसे फिर से चलाने के लिए, `oneuptime` फ़ोल्डर में:

```bash
npm run doctor
```

`npm start` के आख़िर की जाँच OneUptime के जवाब देने से पहले हार मान गई। पहली शुरुआत में, जब इमेज डाउनलोड होती हैं और डेटाबेस बनते हैं, जाँच के इंतज़ार से ज़्यादा समय लग सकता है। अपग्रेड में भी इतना समय लग सकता है, जब डेटाबेस माइग्रेशन चलते हैं: ऐप का लॉग बताता है कि कौन-सा माइग्रेशन चल रहा है, जब कोई लंबा चलता है तो हर 30 सेकंड में, और क्या वह किसी लॉक का इंतज़ार कर रहा है। उसे पूरा होने दें, क्योंकि OneUptime को फिर से शुरू करने से चल रहा माइग्रेशन वापस हो जाता है और अगली शुरुआत उसे फिर से चलाती है। देखें कि क्या चल रहा है और लॉग पढ़ें:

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

जब कोई ऑर्डर विफल होता है, तो ऐप `CoreSSL:EnsurePrimaryHostCertificate` से शुरू होने वाली एक त्रुटि लॉग करता है, जिसके बाद उसी पंक्ति में Let's Encrypt की अपनी वजह होती है और यह कि क्या करना है:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
```
:::

:::details ingress का पोर्ट बदलने के बाद साथ आने वाला प्रोब डिस्कनेक्टेड दिखाता है
Admin Dashboard प्रोब को **सेटिंग्स > सभी प्रोजेक्ट के साथ साझा > वैश्विक प्रोब** के तहत दिखाता है। यह OneUptime तक `GLOBAL_PROBE_1_ONEUPTIME_URL` पर पहुँचता है, जो डिफ़ॉल्ट रूप से `http://localhost` (पोर्ट 80) है। जब तक यह `localhost` की ओर इशारा करता है, `npm start` इसे ingress के पोर्ट पर ले जाता है। अगर आपने इसे किसी दूसरे पते पर सेट किया है, या OneUptime को Docker CLI से शुरू किया है, तो इसे ingress के नए पोर्ट पर सेट करें, उदाहरण के लिए `http://localhost:8080`, और OneUptime को फिर से शुरू करें।
:::

:::details OneUptime स्वास्थ्य बताता है कि PostgreSQL क्वेरी किसी लॉक की प्रतीक्षा करती हैं
**OneUptime स्वास्थ्य** उन क्वेरी को गिनता है जिन्होंने किसी लॉक के लिए 30 सेकंड से ज़्यादा प्रतीक्षा की है, और लॉक पकड़े हुए सेशन का नाम बताता है: उसकी प्रक्रिया ID, ऐप्लिकेशन, उपयोगकर्ता, पता और स्थिति, जैसे `pid 4123 (psql, postgres@10.0.0.5, idle in transaction)`। ऐसी पाँच प्रतीक्षाएँ ठीक करने वाली चीज़ हैं, और 5 मिनट से ज़्यादा चली एक प्रतीक्षा देखने लायक है। OneUptime के अपने किसी एडवाइज़री लॉक की प्रतीक्षा कभी नहीं गिनी जाती: जब एक रेप्लिका माइग्रेशन चलाती है, तो दूसरी उसकी प्रतीक्षा करती है, और किसी प्रोजेक्ट की सीमाओं से बँधे राइट जान-बूझकर बारी-बारी से होते हैं।

आम कारण ट्रांज़ैक्शन में छूटा हुआ कोई सेशन होता है, जैसे `BEGIN` के बाद खुला छोड़ा गया कोई `psql`। निष्कर्ष जो प्रक्रिया ID बताता है, उससे उसे ख़त्म करें। उसका खुला ट्रांज़ैक्शन रोलबैक हो जाता है:

```bash
echo "SELECT pg_terminate_backend(4123);" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

माइग्रेशन चलाने वाले सेशन को कभी ख़त्म न करें: जब लॉक पकड़े हुए सेशन OneUptime का कोई माइग्रेशन चला रहा हो, तो निष्कर्ष यह बताता है, और उसके पूरा होते ही क्वेरी आगे बढ़ती हैं।
:::

:::details OneUptime स्वास्थ्य बताता है कि कोई PostgreSQL ट्रांज़ैक्शन घंटों से खुला है
OneUptime के अपने सेशन किसी ट्रांज़ैक्शन को देर तक खुला नहीं रख सकते। उसके डेटाबेस का कोई दूसरा क्लाइंट रख सकता है: `BEGIN` के बाद खुला छोड़ा गया `psql`, कोई लंबा `pg_dump`, कोई रिपोर्टिंग टूल, कोई प्रिपेयर्ड ट्रांज़ैक्शन जिसे किसी ने कमिट नहीं किया, या कोई रेप्लिकेशन स्लॉट जिसका स्टैंडबाय या कंज़्यूमर पीछे रह गया। vacuum ऐसी पंक्ति नहीं हटा सकता जिसे ऐसा ट्रांज़ैक्शन अब भी देख सकता है, इसलिए टेबल और उनके इंडेक्स बढ़ते हैं और क्वेरी धीमी हो जाती हैं।

**OneUptime स्वास्थ्य** बताता है कि किसने एक घंटे से ज़्यादा समय से कोई ट्रांज़ैक्शन खुला रखा है: सेशन, उसकी प्रक्रिया ID, ऐप्लिकेशन, उपयोगकर्ता, पते और स्थिति के साथ; प्रिपेयर्ड ट्रांज़ैक्शन, उसके gid के साथ; या रेप्लिकेशन स्लॉट। 6 घंटे के बाद, या जब यह vacuum को 100 मिलियन से ज़्यादा ट्रांज़ैक्शन ID से पीछे रोक दे, तो यह ठीक करने वाली चीज़ है। बैकअप या रीस्टोर को, जैसे `npm run backup` के `pg_dump` को, निष्कर्ष बैकअप या रीस्टोर ही बताता है: जब तक वह अटका न हो, उसे पूरा होने दें। OneUptime का माइग्रेशन चलाने वाले सेशन को कभी ख़त्म न करें।

निष्कर्ष जो प्रक्रिया ID बताता है, उससे सेशन ख़त्म करें। उसका खुला ट्रांज़ैक्शन रोलबैक हो जाता है:

```bash
echo "SELECT pg_terminate_backend(4123);" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

OneUptime स्वास्थ्य ऐसी टेबल का नाम भी बताता है जिसमें एक मिलियन से ज़्यादा मृत पंक्तियाँ हैं, जो उसकी लाइव पंक्तियों के पाँचवें हिस्से से ज़्यादा हैं, और जिसे vacuum ने एक दिन से साफ़ नहीं किया है। जब कुछ भी vacuum को न रोक रहा हो, तो निष्कर्ष जिस टेबल का नाम देता है, उस पर vacuum चलाएँ:

```bash
echo 'VACUUM (VERBOSE, ANALYZE) public."MonitorProbe";' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

अगर ऐसा फिर हो, तो जाँचें कि autovacuum चालू है, PostgreSQL के लिए भी और उस टेबल के लिए भी।
:::

:::details OneUptime स्वास्थ्य बताता है कि PostgreSQL, ClickHouse या Valkey जवाब नहीं देता
**OneUptime स्वास्थ्य** त्रुटि की पहली पंक्ति के साथ कारण बताता है: कनेक्शन अस्वीकार हुआ, होस्टनेम रिज़ॉल्व नहीं होता, TLS विफल हुआ, प्रमाणीकरण विफल हुआ, डेटाबेस मौजूद नहीं है, डेटास्टोर के पास उतने क्लाइंट हैं जितने वह अनुमति देता है, वह अब भी शुरू हो रहा है, या वह अपनी डिस्क पर नहीं लिख सकता। सुधार `config.env` की वे सेटिंग्स बताता है जिन्हें बदलना है, जैसे गलत PostgreSQL पासवर्ड के लिए `DATABASE_PASSWORD`, फिर `npm start`। त्रुटि में मौजूद पासवर्ड या कनेक्शन स्ट्रिंग कभी नहीं दिखाई जाती।

PostgreSQL जवाब दे सकता है जबकि OneUptime की क्वेरी विफल होती हैं: OneUptime के अपने पूल का हर कनेक्शन धीमी या रुकी हुई क्वेरी ने पकड़ रखा है, इसलिए हर क्वेरी एक कनेक्शन का इंतज़ार करती है और विफल हो जाती है। तब OneUptime स्वास्थ्य पूल के बाहर अपना एक कनेक्शन खोलता है, और बताता है कि पूल भरा है जबकि PostgreSQL जवाब देता है। उसकी PostgreSQL लॉक प्रतीक्षाएँ और लंबे ट्रांज़ैक्शन रास्ते में आने वाले सेशन बताते हैं: पहले उन्हें ख़त्म करें। जो पूल जाँच शुरू होते समय और ख़त्म होते समय भरा था, और जिसमें क्वेरी इंतज़ार कर रही थीं, वह देखने लायक है, भले ही उसकी क्वेरी अब भी पूरी हो रही हों।

हर कंटेनर का पूल `DATABASE_MAX_OPEN_CONNECTIONS` कनेक्शन रखता है, डिफ़ॉल्ट रूप से 50। अगर OneUptime को ज़्यादा चाहिए, तो इसे `config.env` में PostgreSQL के `max_connections` (`POSTGRES_MAX_CONNECTIONS`, डिफ़ॉल्ट रूप से 500) के भीतर बढ़ाएँ, हर कंटेनर के पूल के लिए जगह छोड़ते हुए, फिर `npm start` चलाएँ।
:::

:::details PostgreSQL की डिस्क भर रही है
साथ आने वाला PostgreSQL अपना डेटा `postgres` वॉल्यूम में, सर्वर की अपनी डिस्क पर रखता है, जिस पर ClickHouse डिस्क जाँच पहले से नज़र रखती है। जब PostgreSQL की अपनी डिस्क हो, तो `config.env` में `POSTGRES_VOLUME_SIZE_BYTES` को उसके आकार पर सेट करें (`500G`, `500Gi`, या बाइट) और `npm start` चलाएँ: तब **OneUptime स्वास्थ्य** बताता है कि वह कितनी भरी है, हर डेटाबेस और WAL को गिनकर, 80% उपयोग से देखने लायक और 90% से ठीक करने वाली चीज़, और **स्वास्थ्य > क्षमता** मास्टर एडमिन को ईमेल भी भेजता है। डिस्क बढ़ाने पर इसे फिर से सेट करें।

जिस रेप्लिकेशन स्लॉट को कुछ भी इस्तेमाल नहीं करता - हटाया गया कोई स्टैंडबाय, रुक गया कोई बैकअप या चेंज-डेटा-कैप्चर टूल - वह अपने आख़िरी इस्तेमाल के बाद का हर WAL सेगमेंट रखता है। OneUptime स्वास्थ्य ऐसे स्लॉट का नाम बताता है जो 1 GB से ज़्यादा रखता है, उसे हटाने वाले कमांड के साथ। उसे सिर्फ़ तब हटाएँ जब किसी को उसकी ज़रूरत न हो:

```bash
echo "SELECT pg_drop_replication_slot('old_standby');" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

जब PostgreSQL कोई राइट इसलिए अस्वीकार करता है क्योंकि उसकी डिस्क भरी है, तो OneUptime स्वास्थ्य आख़िरी अस्वीकार के बाद 10 मिनट तक यह बताता है, आकार सेट हो या न हो, और जब PostgreSQL जवाब देना बंद कर दे, तो बताता है कि उसकी डिस्क ने उसे रोक दिया।
:::

:::details आपको किसी एक सेवा की DEBUG पंक्तियाँ चाहिए
Admin Dashboard में **OneUptime स्वास्थ्य > डायग्नोस्टिक लॉग** खोलें और किसी एक सेवा का लॉग लेवल बढ़ाएँ: ऐप, वर्कर (उसके साथ क्रिटिकल वर्कर), टेलीमेट्री राइटर, ग्लोबल प्रोब या ग्लोबल Runner। एक लेवल चुनें और कितनी देर के लिए: 15 मिनट, 1 घंटा या 4 घंटे। कुछ भी फिर से शुरू नहीं होता, इसलिए आप जिसे डीबग कर रहे हैं, वह वैसा ही रहता है। ऐप, वर्कर और टेलीमेट्री राइटर 10 सेकंड के भीतर उस लेवल पर लॉग करने लगते हैं; साथ आने वाले प्रोब और ग्लोबल Runner अपने अगले चेक-इन से, एक मिनट के भीतर। समय पूरा होने पर, या जब आप **अभी LOG_LEVEL पर लौटाएँ** चुनते हैं, हर एक अपने-आप `LOG_LEVEL` पर लौट जाता है। **इंस्टेंस लॉग** दर्ज करता है कि किसने कौन-सा लेवल बढ़ाया, और वह कब वापस गया। DEBUG पंक्तियों में संवेदनशील डेटा हो सकता है, इसलिए लेवल सिर्फ़ उतनी देर बढ़ाएँ जितनी ज़रूरत हो।

किसी एक सेवा को उसके अपने लेवल पर रखने के लिए, `config.env` में उसका वेरिएबल सेट करें और `npm start` चलाएँ: `APP_LOG_LEVEL`, `GLOBAL_PROBE_1_LOG_LEVEL`, `GLOBAL_PROBE_2_LOG_LEVEL` या `GLOBAL_RUNNER_LOG_LEVEL`, और `docker-compose.scale.yml` के साथ `WORKER_LOG_LEVEL`, `CRITICAL_WORKER_LOG_LEVEL` और `TELEMETRY_WRITER_LOG_LEVEL`। ख़ाली होने पर हर एक `LOG_LEVEL` का पालन करता है।
:::

:::details किसी त्रुटि संदेश में संदर्भ दिया गया है
संदर्भ, जैसे `1a2b3c4d`, विफल हुए अनुरोध की id की शुरुआत है, और उस अनुरोध के लिए OneUptime का जवाब अपने `X-Request-Id` हेडर में पूरी id बताता है। ingress और ऐप दोनों अनुरोध की अपनी पंक्तियों पर id लिखते हैं: ingress अपनी एक्सेस पंक्ति के अंत में, `req=` और id के रूप में, और ऐप जवाब देते समय लिखी अपनी हर पंक्ति के समय और लेवल के बाद, `[ref 1a2b3c4d]` के रूप में। ऐप किसी त्रुटि को उसके स्टैक के साथ, अपनी अलग पंक्ति पर लिखता है जिसमें संदर्भ होता है, इसलिए दोनों लॉग में संदर्भ खोजने पर दिखता है कि क्या विफल हुआ और कहाँ:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app ingress | grep -i -A 20 1a2b3c4d
```

`LOG_FORMAT=json` के साथ, ऐप की हर पंक्ति अपने `reference` फ़ील्ड में संदर्भ रखती है, और `requestId` में पूरी id।

OneUptime के आगे लगी प्रॉक्सी `X-Request-Id` में अपनी id भेज सकती है, ताकि उसके लॉग उसी अनुरोध का नाम लें। OneUptime ऐसी id रखता है जो आठ हेक्साडेसिमल अंकों से शुरू होती है और आगे 120 तक अक्षरों, अंकों, बिंदुओं, डैश, अंडरस्कोर या कोलन के साथ चलती है, जैसे कोई UUID, और किसी भी दूसरी id को अपनी id से बदल देता है।
:::

## अगले कदम

:::cards
- [सर्वर का सेटअप पूरा करें](/docs/installation/self-hosting-guide#सर्वर-का-सेटअप-पूरा-करें): ईमेल, फिर SMS और कॉल, हर एक के साथ एक टेस्ट।
- [त्वरित शुरुआत](/docs/introduction/quickstart): आपका पहला मॉनिटर, पहली ऑन-कॉल नीति और पहला स्थिति पृष्ठ।
- [OneUptime अपग्रेड करना](/docs/installation/upgrading): हर मेजर संस्करण आपसे क्या माँगता है।
- [सेल्फ़-होस्टेड आर्किटेक्चर](/docs/self-hosted/architecture): कंपोनेंट आपस में कैसे जुड़ते हैं।
:::
