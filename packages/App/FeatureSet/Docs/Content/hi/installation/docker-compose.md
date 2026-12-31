# Docker Compose

Docker Compose से एक ही Linux सर्वर पर पूरा, मुफ़्त OneUptime इंस्टेंस चलाएँ। यह पेज आपको एक नए सर्वर से चलते हुए इंस्टेंस तक ले जाता है, फिर HTTPS, प्रोडक्शन के लिए मज़बूती, बैकअप, अपडेट और हटाने के बारे में बताता है। इसके बजाय OneUptime के अपने कोड पर काम करने के लिए देखें [स्थानीय विकास](/docs/installation/local-development)।

:::cards
- [OneUptime इंस्टॉल करें](#oneuptime-इंस्टॉल-करें): नए सर्वर से आपके पहले खाते तक, पाँच चरणों में।
- [HTTPS सेट अप करें](#https-सेट-अप-करें): OneUptime को सर्टिफ़िकेट लेने दें, या आगे अपनी ख़ुद की प्रॉक्सी लगाएँ।
- [प्रोडक्शन चेकलिस्ट](#प्रोडक्शन-चेकलिस्ट): असली ट्रैफ़िक आने से पहले क्या तय करना है।
- [OneUptime अपडेट करें](#oneuptime-अपडेट-करें): नवीनतम रिलीज़ पर जाएँ।
:::

## यह कैसे काम करता है

Docker Compose, OneUptime के हर हिस्से को आपके सर्वर पर कंटेनर के रूप में चलाता है। सारा ट्रैफ़िक `ingress` कंटेनर से आता है, जो उसे `app` तक भेजता है। ऐप अपना डेटा PostgreSQL और ClickHouse में रखता है। साथ आने वाला प्रोब आपके मॉनिटरों की जाँच चलाता है और ingress के ज़रिए नतीजे वापस भेजता है।

```mermaid title="Docker Compose डिप्लॉयमेंट"
flowchart TB
    Users["उपयोगकर्ता<br/>और एजेंट"]
    Proxy["आपकी रिवर्स<br/>प्रॉक्सी,<br/>वैकल्पिक"]
    Targets["आपकी मॉनिटर की<br/>जाने वाली साइटें"]
    subgraph Server["आपका सर्वर"]
        Ingress["ingress"]
        App["app"]
        Probe["probe-1,<br/>browser-runner"]
        Runner["global-runner"]
        subgraph Data["डेटा स्टोर"]
            direction LR
            PG[("postgres")]
            CH[("clickhouse")]
        end
    end
    Users -->|HTTPS| Proxy
    Proxy -->|HTTP| Ingress
    Users -.->|"प्रॉक्सी<br/>के बिना"| Ingress
    Ingress --> App
    App --> PG
    App --> CH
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
| `browser-runner` | `oneuptime/browser-runner` | वे ब्राउज़र जिनमें `probe-1` सिंथेटिक मॉनिटर चलाता है: Chromium और Firefox। इस तक सिर्फ़ `probe-1` पहुँचता है। जो प्रोब आप खुद चलाते हैं, उसे अपना अलग `browser-runner` चाहिए: [सिंथेटिक मॉनिटर चलाएँ](/docs/probe/custom-probe#सिंथेटिक-मॉनिटर-चलाएँ) देखें। |
| `global-runner` | `oneuptime/runner` | साथ आने वाला ग्लोबल Runner, जो हर प्रोजेक्ट के लिए रनबुक के JavaScript चरण और OneUptime AI के कोड सुधार चलाता है। |
| `postgres` | `postgres:17` | कॉन्फ़िगरेशन और स्थिति: मॉनिटर, घटनाएं, उपयोगकर्ता। `postgres` वॉल्यूम में रखा जाता है। |
| `clickhouse` | `clickhouse/clickhouse-server:26.8.80.15` | टेलीमेट्री: लॉग, मेट्रिक्स, ट्रेस और एक्सेप्शन। `clickhouse` वॉल्यूम में रखी जाती है। |
| `valkey` | `valkey/valkey:9.1-alpine` | एक कैश, जिसे कई OneUptime सर्वर साझा करते हैं। अकेली `app` अपना कैश अपनी ही प्रोसेस में रखती है, इसलिए यह सेवा अपने आप शुरू नहीं होती: इसे `COMPOSE_PROFILES` की `ha` प्रोफ़ाइल शुरू करती है, और स्केल ओवरले की कोई भी प्रोफ़ाइल भी। |

नया इंस्टॉल `postgres:17` चलाता है: PostgreSQL के पहली बार शुरू होने से पहले `npm start` `config.env` में `POSTGRES_VERSION=17` सेट करता है। जिस इंस्टॉल की `config.env` में `POSTGRES_VERSION` नहीं है, वह `postgres:15` चलाता है, जब तक `npm run upgrade-postgres` उसे PostgreSQL 17 और `postgres-17` वॉल्यूम पर नहीं ले जाता, जैसा [PostgreSQL को नए मेजर संस्करण पर ले जाएँ](#postgresql-को-नए-मेजर-संस्करण-पर-ले-जाएँ) में बताया गया है। स्टैंडअलोन त्वरित शुरुआत `postgres:15` चलाती है।

Valkey के बिना, `app` वह सब अपनी ही मेमोरी में रखता है जो Valkey रखता। रुकते समय वह इसे PostgreSQL में लिख देता है, इसलिए OneUptime को रीस्टार्ट या अपडेट करने पर कुछ नहीं खोता। अगर उसे अचानक मार दिया जाए या उसका सर्वर फेल हो जाए, तब भी जिन्हें वह पेज करने वाला था उन सबको पेज किया जाता है: सिर्फ़ कुछ गिनतियों के आख़िरी सेकंड खोते हैं, और जो उस पल साइन इन कर रहा था वह फिर से शुरू करता है। बाद में OneUptime को Valkey देने पर, या उसे फिर से बंद करने पर, गिनतियाँ साथ चली जाती हैं, और जो खोना नहीं चाहिए वह PostgreSQL में ही रहता है।

> [!NOTE]
> `valkey` सेवा चलाने के लिए, `config.env` में `COMPOSE_PROFILES` में `ha` जोड़ें और `VALKEY_HOST=valkey` सेट करें। यह [Valkey](https://valkey.io) चलाती है, जो Redis 7.2 का BSD लाइसेंस वाला फ़ोर्क है, और `VALKEY_*` सेटिंग्स से कॉन्फ़िगर होती है। Redis प्रोटोकॉल वाला कोई भी सर्वर काम करता है: चाहें तो `VALKEY_HOST` को किसी मैनेज्ड Redis की ओर करें। 13.0.0 तक इन सेटिंग्स के नाम `REDIS_*` थे; पुराने नाम अब भी पढ़े जाते हैं, और कंटेनर अब भी होस्टनेम `redis` पर जवाब देता है। पुराने `config.env` में बदलाव की ज़रूरत नहीं है: जब उसका `VALKEY_HOST` या `REDIS_HOST` `valkey` सेवा की ओर हो और उसे कुछ भी शुरू न करता हो, तो `npm start` उस सेटिंग को खाली कर देता है और यह बताता है।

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
- **पोर्ट 80, 443 और 4317**, सर्वर पर खाली। नीचे दी गई तालिका हर वह पोर्ट बताती है जिसे OneUptime होस्ट पर इस्तेमाल करता है।

| होस्ट पोर्ट | किसके द्वारा इस्तेमाल | सेटिंग | किस काम का |
| --- | --- | --- | --- |
| 80 | `ingress` | `ONEUPTIME_HTTP_PORT` | डैशबोर्ड, API, टेलीमेट्री इनजेस्ट और Let's Encrypt सत्यापन। |
| 443 | `ingress` | `STATUS_PAGE_HTTPS_PORT` | जब OneUptime सर्टिफ़िकेट संभालता है तब आपके इंस्टेंस के लिए HTTPS, और कस्टम डोमेन पर स्थिति पृष्ठ और डैशबोर्ड के लिए। |
| 4317 | `ingress` | `ONEUPTIME_OTLP_GRPC_PORT` | बिना TLS के gRPC पर OTLP, OpenTelemetry एक्सपोर्टर से और आपकी अपनी प्रॉक्सी से। इसे बंद करने के लिए सेटिंग ख़ाली छोड़ें। [gRPC पर OTLP भेजें](#grpc-पर-otlp-भेजें) देखें। |
| 5400 | `postgres` | `DATABASE_PUBLISHED_PORT` | `npm run backup` और `restore.sh` को सर्वर से ही PostgreSQL तक पहुँचने देता है। यह सिर्फ़ `127.0.0.1` पर प्रकाशित है। |
| 3874 | `probe-1` | `GLOBAL_PROBE_1_PORT` | प्रोब का अपना सर्वर। सर्वर के बाहर किसी को इसकी ज़रूरत नहीं। |
| 4100 | `browser-runner` | `GLOBAL_PROBE_1_BROWSER_RUNNER_PORT` | यहाँ `probe-1` उसे सिंथेटिक जाँचें सौंपता है, सिर्फ़ `127.0.0.1` पर। जब पोर्ट किसी और प्रोग्राम के पास हो, तो `npm start` यह बताता है: इसे किसी खाली पोर्ट पर सेट करें। |
| 5140, UDP और TCP | `probe-1` | `GLOBAL_PROBE_1_SYSLOG_RECEIVER_PORT` | आपके नेटवर्क डिवाइस से Syslog। [नेटवर्क इवेंट](/docs/monitor/network-events) देखें। |
| 2055, 4739 और 6343, UDP | `probe-1` | `GLOBAL_PROBE_1_NETFLOW_RECEIVER_PORT`, `GLOBAL_PROBE_1_IPFIX_RECEIVER_PORT`, `GLOBAL_PROBE_1_SFLOW_RECEIVER_PORT` | आपके नेटवर्क डिवाइस से NetFlow, IPFIX और sFlow। [नेटवर्क ट्रैफ़िक](/docs/monitor/network-traffic) देखें। |
| 162, UDP | `probe-1` | `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_PORT` | SNMP ट्रैप। अगर सर्वर पर कोई दूसरा प्रोग्राम इस पोर्ट का उपयोग कर रहा है, तो 1024 से ऊपर का कोई पोर्ट सेट करें, जैसे `1162`, और अपने डिवाइस के ट्रैप वहाँ भेजें। [नेटवर्क डिवाइस मॉनिटर](/docs/monitor/network-device-monitor) देखें। |

`probe-1` होस्ट का नेटवर्क इस्तेमाल करता है, इसलिए वह सर्वर के हर पते पर syslog, फ़्लो रिकॉर्ड और SNMP ट्रैप सुनता है। अपने फ़ायरवॉल से उन पोर्ट तक सिर्फ़ अपने नेटवर्क डिवाइस को पहुँचने दें। किसी रिसीवर को बंद करने के लिए, `config.env` में उसकी सेटिंग `false` पर सेट करें और `npm start` चलाएँ: `GLOBAL_PROBE_1_SYSLOG_RECEIVER_ENABLED`, `GLOBAL_PROBE_1_NETFLOW_RECEIVER_ENABLED` (फ़्लो के तीनों पोर्ट) या `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_ENABLED`। `0` पर सेट किया गया फ़्लो पोर्ट सिर्फ़ उसी पोर्ट को बंद करता है। कम-RAM ओवरले, `docker-compose.low-ram.yml`, syslog रिसीवर और फ़्लो कलेक्टर को बंद रखता है।

इन पोर्ट का खाली होना ज़रूरी नहीं है। जब कोई दूसरा प्रोग्राम किसी पोर्ट को पकड़े हुए हो, तो वह रिसीवर बंद रहता है और बाकी OneUptime चलता रहता है। प्रोब का लॉग बताता है कि वह कौन-सा पोर्ट नहीं खोल सका, और `npm run doctor` वह सेटिंग बताता है जो उसे दूसरे पोर्ट पर ले जाती है।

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
- कम-RAM और स्केल ओवरले।
- पोर्ट 4317 पर gRPC पर OTLP, जिसे पूरा इंस्टॉल खोलता है: त्वरित शुरुआत इसे तभी खोलती है जब `.env` में `ONEUPTIME_OTLP_GRPC_PORT` सेट हो, जैसा फ़ाइल का हेडर दिखाता है।

यदि आपके पास पहले से Compose v2 प्लगइन के साथ Docker है और आप रिपॉज़िटरी क्लोन किए बिना या होस्ट पर Node.js इंस्टॉल किए बिना OneUptime शुरू करना चाहते हैं, तो स्टैंडअलोन `compose.quickstart.yml` फ़ाइल को, उसके साथ प्रोब की seccomp प्रोफ़ाइल रखकर, डाउनलोड करें और उसी फ़ोल्डर में चलाएँ:

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml up -d
```

पहली बार शुरू होने पर, `init-secrets` स्थायी Docker वॉल्यूम में रैंडम 256-बिट सीक्रेट बनाता है ताकि रीस्टार्ट उन्हें अपने-आप दोबारा इस्तेमाल करें, और ClickHouse कॉन्फ़िगरेशन सीधे Compose फ़ाइल के भीतर जुड़ा है। `browser-runner` सेवा आपके सिंथेटिक मॉनिटर के ब्राउज़र को पूर्ण इंस्टॉल की तरह ही सीमित करके चलाता है, जिसकी seccomp प्रोफ़ाइल `compose.quickstart.seccomp.json` में है: इसे उसी फ़ोल्डर में रखें, वरना शुरुआत कुछ भी बदलने से पहले रुक जाती है।

कस्टम `HOST`, HTTPS, पोर्ट, ईमेल या अपने सीक्रेट सेट करने के लिए `compose.quickstart.yml` के साथ एक मानक `.env` फ़ाइल रखें और `docker compose -f compose.quickstart.yml up -d` फिर से चलाएँ। [`config.example.env`](https://github.com/OneUptime/oneuptime/blob/release/config.example.env) में ऐप, ingress, प्रोब और Runner के लिए जो भी सेटिंग है, वह वहाँ काम करती है, और उसका डिफ़ॉल्ट वही है जो पूर्ण इंस्टॉल में है। जिस मान में `$` या `#` हो, उसे सिंगल कोट्स में रखें, जैसे `GLOBAL_EMAIL_SMTP_PASSWORD='p@ss$word #1'`: इनके बिना Compose `$` को किसी वेरिएबल की शुरुआत और `#` को किसी टिप्पणी की शुरुआत मानता है।

फिर ऐप चालू होने पर अपने लॉग में जो साइन-अप लिंक लिखता है, उससे एडमिन खाता बनाएँ: पहला खाता सिर्फ़ वही लिंक बना सकता है, क्योंकि उसमें सर्वर का सेटअप टोकन होता है। यह कमांड उसे ढूँढती है:

```bash
docker compose -f compose.quickstart.yml logs app | grep "Create the admin account at"
```

जब कुछ काम न करे, तो `compose.quickstart.yml` के बगल में त्वरित शुरुआत का doctor चलाएँ। यह OneUptime की अपनी इमेज पर, त्वरित शुरुआत के नेटवर्क पर चलता है, इसलिए इसे न रिपॉज़िटरी चाहिए, न Node.js:

```bash
docker compose -f compose.quickstart.yml run --rm doctor
```

यह जाँचता है कि PostgreSQL और ClickHouse जवाब देते हैं (और Valkey भी, जब `.env` में उसका पता हो) और ऐप तैयार है, OneUptime से पूछता है कि उसे अपने बारे में क्या दिखता है, जैसे `npm run doctor` पूछता है, और जो गलत है उसे सूचीबद्ध करता है, सबसे गंभीर पहले, हर एक उसके समाधान के साथ, फिर वह जो जानने लायक है पर कोई ख़राबी नहीं, • से चिह्नित, जैसे कौन-से प्रोडक्ट बंद हैं। जब ✗ से चिह्नित किसी चीज़ को ठीक करना हो तो यह `1` के साथ बाहर निकलता है, और `--json` और `--quiet` वैसे ही लेता है जैसे `npm run doctor` लेता है। यह कंटेनर को ख़ुद नहीं देखता, और उनके लिए `docker compose -f compose.quickstart.yml ps` चलाने को कहता है, जब तक आप उस रन के लिए उसे Docker सॉकेट, केवल पढ़ने के लिए, न दें:

```bash
docker compose -f compose.quickstart.yml run --rm -u root -v /var/run/docker.sock:/var/run/docker.sock:ro doctor
```

:::details Compose Manager के साथ Unraid पर स्टैंडअलोन त्वरित शुरुआत चलाएँ
Unraid के Apps टैब से Compose Manager (या Compose Manager Plus) इंस्टॉल करें, फिर SSD या कैश-आधारित `appdata` शेयर पर स्थायी फ़ोल्डर बनाएँ ताकि PostgreSQL, ClickHouse और जनरेट किए गए सीक्रेट `docker.img` के बाहर रहें:

```bash
mkdir -p /mnt/user/appdata/oneuptime/{postgres,clickhouse,server-secrets,agent-secrets}
```

Unraid में Docker खोलें, Add Stack पर क्लिक करें और स्टैक का नाम `oneuptime` रखें। Compose टैब में `https://oneuptime.com/compose.quickstart.yml` पेस्ट करें और सबसे नीचे के `volumes:` ब्लॉक को इससे बदलें: डेटा और सीक्रेट उन फ़ोल्डरों में जाते हैं, और बाकी वॉल्यूम `docker.img` में रहते हैं:

```yaml title="compose.quickstart.yml"
volumes:
  postgres:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/postgres
  clickhouse:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/clickhouse
  server-secrets:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/server-secrets
  agent-secrets:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/agent-secrets
  runner-secrets:
  postgres-secrets:
  clickhouse-secrets:
  valkey-secrets:
  ingress-secrets:
  valkey:
  clamav:
  browser-runner-key:
  telemetry-wal:
```

स्टैक को अपनी Compose फ़ाइल के पास `compose.quickstart.seccomp.json` भी चाहिए, जो प्रोब के ब्राउज़रों की सुरक्षा प्रोफ़ाइल है: इसके बिना कुछ भी शुरू नहीं होता। इसे Unraid के टर्मिनल में स्टैक के फ़ोल्डर में डाउनलोड करें (यह `oneuptime` नाम के स्टैक का फ़ोल्डर है; अगर आपने कोई और नाम या फ़ोल्डर चुना है, तो वही इस्तेमाल करें):

```bash
curl -fsSL https://oneuptime.com/compose.quickstart.seccomp.json -o /boot/config/plugins/compose.manager/projects/oneuptime/compose.quickstart.seccomp.json
```

Unraid का WebGUI पोर्ट 80 और 443 का उपयोग करता है, इसलिए ENV टैब में OneUptime को अन्य पोर्ट पर ले जाएँ और `HOST` को अपने Unraid पते और पोर्ट पर सेट करें (या अपने रिवर्स प्रॉक्सी के पीछे `HOST=oneuptime.example.com`, `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` और `TRUSTED_PROXY_HOPS=2` के साथ चलाएँ):

```ini title=".env"
HOST=192.168.1.50:8080
HTTP_PROTOCOL=http
ONEUPTIME_HTTP_PORT=8080
STATUS_PAGE_HTTPS_PORT=8443
```

`compose.quickstart.yml` में `probe-1` आंतरिक `oneuptime` ब्रिज नेटवर्क के ज़रिए `ingress` तक पहुँचता है, इसलिए होस्ट पोर्ट बदलने से साथ आया प्रोब डिस्कनेक्ट नहीं होता। Compose Up पर क्लिक करें और `http://192.168.1.50:8080` खोलें।
:::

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

`config.env` में आपके इंस्टॉल का हर पासवर्ड और हर कुंजी होगी। `npm start` उन्हें लिखने से पहले इसे सिर्फ़ आपके पढ़ने और लिखने लायक बना देता है (मोड `600`), और ऐसी `config.env` के बारे में चेतावनी देता है जिसे सर्वर के दूसरे उपयोगकर्ता पढ़ सकते हैं। देखें [अपने सीक्रेट स्टोर में सीक्रेट रखें](/docs/self-hosted/hardening#सीक्रेट-अपने-सीक्रेट-स्टोर-में-रखें)।

`config.example.env` उन सेटिंग्स की सूची देती है जिन्हें ज़्यादातर इंस्टॉल बदलते हैं। OneUptime का सर्वर जो भी दूसरी सेटिंग पढ़ता है, वह भी `config.env` में काम करती है, जैसे साइन-इन की दर सीमा के लिए `IDENTITY_LOGIN_RATE_LIMIT_PER_IP_PER_WINDOW=50`: `npm start` उसे OneUptime तक पहुँचाता है, और जो सेटिंग आप सेट नहीं करते, वह अपना डिफ़ॉल्ट रखती है।

[सेटिंग्स संदर्भ](/docs/self-hosted/settings-reference) हर सेटिंग को, उसके डिफ़ॉल्ट और उसे सेट करने वाली Helm चार्ट की वैल्यू के साथ, सूचीबद्ध करता है।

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

सादा `docker compose` `.env` पढ़ता है, `config.env` नहीं। इसे `WithConfig.sh` के बिना चलाने के लिए एक बार `.env` को `config.env` से लिंक करें: `ln -s config.env .env`। तब भी यह कम-RAM ओवरले (`ONEUPTIME_COMPOSE_OVERLAY=low-ram`) नहीं जोड़ता, और आपके शेल से export किए गए वेरिएबल को `.env` वालों पर वरीयता देता है। अगर आप इनमें से किसी एक पर निर्भर हैं, तो `npm start` या `sh Scripts/Install/WithConfig.sh docker compose ...` इस्तेमाल करें।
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

जब तक आप HTTPS जोड़ने के तीन तरीकों में से एक नहीं चुनते, OneUptime सादा HTTP देता है:

| | OneUptime को सर्टिफ़िकेट लेने दें | अपना ख़ुद का सर्टिफ़िकेट इस्तेमाल करें | अपनी ख़ुद की रिवर्स प्रॉक्सी इस्तेमाल करें |
| --- | --- | --- | --- |
| **TLS कहाँ खत्म होता है** | OneUptime का `ingress`, Let's Encrypt के एक निःशुल्क सर्टिफ़िकेट के साथ जिसे वह ख़ुद रिन्यू करता है | OneUptime का `ingress`, आपके दिए सर्टिफ़िकेट के साथ: आपके अपने प्रमाणपत्र प्राधिकरण से, वाइल्डकार्ड, या आपका ख़रीदा हुआ | आपकी प्रॉक्सी: Caddy, Nginx या कोई लोड बैलेंसर |
| **आपको क्या चाहिए** | सर्वर की ओर इशारा करने वाला एक सार्वजनिक डोमेन नाम, और इंटरनेट से पहुँचने योग्य पोर्ट 80 और 443 | आपके डोमेन का सर्टिफ़िकेट और उसकी निजी कुंजी | एक प्रॉक्सी, और आपके डोमेन का सर्टिफ़िकेट |
| **सेटिंग्स** | `PROVISION_SSL=true`, `HTTP_PROTOCOL=https` | `SSL_CERTIFICATE_FILE`, `SSL_CERTIFICATE_KEY_FILE`, `HTTP_PROTOCOL=https` | `PROVISION_SSL=false`, `HTTP_PROTOCOL=https`, `TRUSTED_PROXY_HOPS=2` |
| **कस्टम डोमेन पर स्थिति पृष्ठ** | बिना किसी अतिरिक्त सेटअप के काम करते हैं | `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt` के साथ निःशुल्क सर्टिफ़िकेट, या हर डोमेन के लिए आपका अपलोड किया हुआ | आपकी प्रॉक्सी को वे डोमेन भी देने होंगे: [अपनी प्रॉक्सी के पीछे कस्टम डोमेन](#अपनी-प्रॉक्सी-के-पीछे-कस्टम-डोमेन) देखें |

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

`HOST` एक डोमेन नाम होना चाहिए: OneUptime किसी IP पते या `localhost` के लिए सर्टिफ़िकेट नहीं ले सकता। `LETS_ENCRYPT_ACCOUNT_KEY` ख़ाली छोड़ने पर OneUptime अपने Let's Encrypt खाते की कुंजी ख़ुद बनाता है और उसे `ENCRYPTION_SECRET` से एन्क्रिप्ट करके अपने डेटाबेस में रखता है, इसलिए डेटाबेस के बैकअप में भी वह रहती है: `npm start` `config.env` में कोई कुंजी नहीं लिखता। `LETS_ENCRYPT_NOTIFICATION_EMAIL` को Let's Encrypt से नवीनीकरण सूचनाएँ मिलती हैं।

#### नई सेटिंग्स के साथ फिर से शुरू करें

```bash
npm start
```

#### अपना इंस्टेंस HTTPS पर खोलें

`https://oneuptime.example.com` खोलें। OneUptime शुरू होते समय सर्टिफ़िकेट ऑर्डर करता है और फिर हर घंटे उसे जाँचता है, और 30 दिन से कम बचने पर उसे रिन्यू करता है। पहला सर्टिफ़िकेट आने तक, आम तौर पर कुछ ही मिनटों में, ingress एक अस्थायी सेल्फ़-साइन्ड सर्टिफ़िकेट देता है और आपका ब्राउज़र चेतावनी दिखाता है।
:::

### किसी दूसरे ACME सर्वर से, या DNS पर, सर्टिफ़िकेट मँगाएँ

OneUptime `HOST` का सर्टिफ़िकेट और कस्टम डोमेन के सर्टिफ़िकेट Let's Encrypt से मँगाता है, जो हर नाम की जाँच इंटरनेट से पोर्ट 80 पर उससे कनेक्ट करके करता है। `config.env` की सेटिंग्स इसे बदलती हैं:

- **कोई दूसरा ACME सर्वर।** `ACME_DIRECTORY_URL` उन्हें आपके अपने ऐसे प्रमाणपत्र प्राधिकरण से मँगाता है जो ACME बोलता है, जैसे step-ca, HashiCorp Vault या Active Directory Certificate Services, जिस तक बिना इंटरनेट वाला सर्वर पहुँच सकता है; या किसी ऐसे सार्वजनिक प्राधिकरण से जो external account binding माँगता है, जैसे ZeroSSL या Sectigo।
- **DNS पर `HOST` का नाम (DNS-01)।** `ACME_DNS_PROVIDER` `HOST` का नाम TXT रिकॉर्ड `_acme-challenge.<HOST>` से साबित करता है, जिसे OneUptime जाँच से पहले आपके DNS प्रदाता के API से जोड़ता है और उसके बाद हटा देता है, ताकि पोर्ट 80 इंटरनेट के लिए बंद रह सके। यह Cloudflare और Amazon Route 53 के साथ काम करता है। कस्टम डोमेन उनके स्वामियों के नाम हैं, ऐसे ज़ोन में जिनमें OneUptime लिख नहीं सकता: उनकी जाँच अब भी पोर्ट 80 पर होती है।

इन्हें [OneUptime को सर्टिफ़िकेट लेने दें](#oneuptime-को-सर्टिफ़िकेट-लेने-दें) की सेटिंग्स के साथ सेट करें, और `npm start` से फिर से शुरू करें। इन सेटिंग्स से पहले की `config.env` में इनकी पंक्तियाँ नहीं होतीं: `npm run update` उन्हें जोड़ता है।

#### आपका अपना ACME सर्वर

उदाहरण के लिए, step-ca के साथ, ऐसे नेटवर्क पर जहाँ इंटरनेट नहीं पहुँचता:

```ini title="config.env"
HOST=oneuptime.example.internal
PROVISION_SSL=true
HTTP_PROTOCOL=https
ACME_DIRECTORY_URL=https://ca.example.internal/acme/acme/directory
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

OneUptime ACME सर्वर से HTTPS पर कनेक्ट करता है, इसलिए उसे सर्वर के सर्टिफ़िकेट पर भरोसा करना होगा: अपने प्रमाणपत्र प्राधिकरण का रूट उस फ़ाइल में रखें जिसका नाम `TRUSTED_CA_CERTIFICATES_FILE` देता है ([अपने खुद के प्रमाणपत्र प्राधिकरण पर भरोसा करें](#अपने-खुद-के-प्रमाणपत्र-प्राधिकरण-पर-भरोसा-करें) देखें)। उसके बिना ऑर्डर विफल होता है और यह बताता है। फिर ACME सर्वर `HOST` के नाम की जाँच सर्वर के पोर्ट 80 पर करता है, या `ACME_DNS_PROVIDER` के साथ DNS पर। ब्राउज़र सर्टिफ़िकेट पर तब भरोसा करते हैं जब जिन डिवाइस पर वे चलते हैं वे आपके प्रमाणपत्र प्राधिकरण पर भरोसा करते हैं, और `npm run doctor` भी उसे उसी फ़ाइल से जाँचता है।

जो ACME सर्वर external account binding माँगता है, उसके लिए वह key ID और HMAC कुंजी सेट करें जो वह आपको दिखाता है, यहाँ ZeroSSL की:

```ini title="config.env"
ACME_DIRECTORY_URL=https://acme.zerossl.com/v2/DV90
ACME_EAB_KID=your-eab-key-id
ACME_EAB_HMAC_KEY=your-eab-hmac-key
```

OneUptime अपने ऑर्डर Let's Encrypt की रेट सीमाओं के भीतर रहने के लिए तभी अंतराल देकर भेजता है जब वह Let's Encrypt से ऑर्डर करता है। 90 दिन से कम चलने वाला सर्टिफ़िकेट, जैसे step-ca के (जब तक आप इसे न बदलें, 24 घंटे), अपनी उम्र के उसी हिस्से में रिन्यू होता है, और **OneUptime स्वास्थ्य** और `npm run doctor` उसी हिस्से में उसके बारे में चेतावनी देते हैं, जैसे 90 दिन वाला: `HOST` का सर्टिफ़िकेट अपनी उम्र के आखिरी तिहाई में रिन्यू होता है, 24 घंटे वाले सर्टिफ़िकेट की समाप्ति से 8 घंटे पहले।

#### DNS पर HOST का नाम साबित करें

Cloudflare के साथ, **My Profile > API Tokens** में एक API टोकन बनाएँ, जिसमें उस ज़ोन के लिए **Zone > Zone > Read** और **Zone > DNS > Edit** अनुमतियाँ हों जिसमें `HOST` है:

```ini title="config.env"
ACME_DNS_PROVIDER=cloudflare
ACME_DNS_CLOUDFLARE_API_TOKEN=your-api-token
```

Amazon Route 53 के साथ, किसी IAM उपयोगकर्ता की access key दें:

```ini title="config.env"
ACME_DNS_PROVIDER=route53
ACME_DNS_ROUTE53_ACCESS_KEY_ID=your-access-key-id
ACME_DNS_ROUTE53_SECRET_ACCESS_KEY=your-secret-access-key
# Optional: found by HOST's name when empty.
ACME_DNS_ROUTE53_HOSTED_ZONE_ID=Z0123456789ABCDEFGHIJ
```

EC2 इंस्टेंस पर, इसके बजाय इंस्टेंस प्रोफ़ाइल की भूमिका इस्तेमाल करने के लिए access key ख़ाली छोड़ें, और इंस्टेंस का metadata hop limit 2 पर सेट करें, ताकि कंटेनर उस तक पहुँच सकें। IAM उपयोगकर्ता या भूमिका को ये अनुमतियाँ चाहिए:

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

ACME सर्वर के रिकॉर्ड जाँचने से पहले OneUptime तब तक इंतज़ार करता है जब तक Route 53 अपने सभी नेम सर्वर पर वह रिकॉर्ड न देने लगे। जब कोई ऑर्डर विफल होता है, तो Admin Dashboard में **OneUptime स्वास्थ्य** कारण बताता है, जैसा DNS प्रदाता ने जवाब दिया: ऐसा टोकन या कुंजी जिसे वह स्वीकार नहीं करता, कोई छूटी हुई अनुमति, या ऐसा कोई ज़ोन नहीं जिसमें `HOST` हो। जिस रिकॉर्ड को OneUptime ऑर्डर के बाद हटा नहीं पाता, उससे कोई नुकसान नहीं होता: लॉग उसका नाम बताता है, और आप उसे हाथ से हटा सकते हैं।

### अपना ख़ुद का सर्टिफ़िकेट इस्तेमाल करें

OneUptime का ingress `HOST` को HTTPS पर ऐसे सर्टिफ़िकेट के साथ देता है जो आपके पास पहले से है: आपके अपने प्रमाणपत्र प्राधिकरण का जारी किया हुआ, वाइल्डकार्ड सर्टिफ़िकेट, या आपका ख़रीदा हुआ। आगे कोई प्रॉक्सी नहीं लगती, और Let's Encrypt से कुछ भी ऑर्डर नहीं होता।

:::steps
#### सर्टिफ़िकेट को certs फ़ोल्डर में रखें

सर्टिफ़िकेट को, उसकी चेन के साथ, और उसकी निजी कुंजी को OneUptime फ़ोल्डर के `certs` फ़ोल्डर में कॉपी करें, और कुंजी को सिर्फ़ उसके स्वामी तक सीमित रखें:

```bash
cp /path/to/fullchain.pem certs/oneuptime.crt
cp /path/to/privkey.pem certs/oneuptime.key
chmod 600 certs/oneuptime.key
```

दोनों फ़ाइलें PEM रूप में हैं। सर्टिफ़िकेट फ़ाइल `-----BEGIN CERTIFICATE-----` से शुरू होती है: पहले आपके डोमेन का सर्टिफ़िकेट, फिर उसे जारी करने वाले प्राधिकरणों के सर्टिफ़िकेट, जैसे `fullchain.pem` उन्हें रखती है। कुंजी फ़ाइल `-----BEGIN PRIVATE KEY-----` से, या उस जैसी किसी पंक्ति से, शुरू होती है, और उसमें कोई पासफ़्रेज़ नहीं होता, जिसे ingress टाइप नहीं कर सकता: `openssl pkey -in key.pem -out key-without-passphrase.pem` उसे बिना पासफ़्रेज़ के लिखता है। `.pfx` या `.p12` फ़ाइल से दोनों `openssl pkcs12 -in cert.pfx -nokeys -out oneuptime.crt` और `openssl pkcs12 -in cert.pfx -nocerts -nodes -out oneuptime.key` से मिलती हैं। Git `certs` फ़ोल्डर में आपकी फ़ाइलों को नहीं छूता।

#### config.env में फ़ाइलों के नाम दें

```ini title="config.env"
HOST=oneuptime.example.com
HTTP_PROTOCOL=https
PROVISION_SSL=false
SSL_CERTIFICATE_FILE=./certs/oneuptime.crt
SSL_CERTIFICATE_KEY_FILE=./certs/oneuptime.key
```

सर्टिफ़िकेट को `HOST` को कवर करना होगा: उसका नाम, या `*.example.com` जैसा वाइल्डकार्ड। दोनों पाथ `./certs/` से शुरू होते हैं: Docker Compose वह फ़ोल्डर, केवल पढ़ने के लिए, ingress में माउंट करता है, और इस सर्वर का कोई दूसरा फ़ोल्डर नहीं। इन सेटिंग्स से पहले की `config.env` में ये पंक्तियाँ नहीं होतीं: `npm run update` उन्हें जोड़ता है।

#### नई सर्टिफ़िकेट सेटिंग्स के साथ फिर से शुरू करें

```bash
npm start
```

`npm start` पहले फ़ाइलों की जाँच करता है, जैसे ingress करता है। यह तब रुक जाता है जब कोई फ़ाइल नहीं मिलती, जब कुंजी सर्टिफ़िकेट की नहीं है, जब सर्टिफ़िकेट `HOST` को कवर नहीं करता, समाप्त हो चुका है या अपनी चेन के बाद आता है, और जब `PROVISION_SSL=true` साथ में `HOST` के लिए एक और सर्टिफ़िकेट ऑर्डर कर देगा। यह बताता है कि क्या बदलना है, और जब कुछ भी गलत न हो, तो `HOST` किस सर्टिफ़िकेट के साथ दिया जाता है। `npm run doctor` भी यही बताता है।

#### अपना इंस्टेंस खोलें और अपना सर्टिफ़िकेट देखें

`https://oneuptime.example.com` खोलें। आपका ब्राउज़र आपका सर्टिफ़िकेट दिखाता है।
:::

सर्टिफ़िकेट रिन्यू करने के लिए, नई फ़ाइलों को उन्हीं नामों से पुरानी फ़ाइलों के ऊपर कॉपी करें। ingress हर मिनट उन्हें फिर से पढ़ता है और एक-दो मिनट के भीतर नया सर्टिफ़िकेट देने लगता है, बिना रीस्टार्ट के। यह सिर्फ़ वही जोड़ी देता है जो उसकी जाँचों में पास हो: उदाहरण के लिए, पुरानी कुंजी के साथ रिन्यू किया गया सर्टिफ़िकेट नहीं दिया जाता। तब ingress अपने पास का सर्टिफ़िकेट रखता है और अपने लॉग, `docker compose logs ingress`, में कारण बताता है।

Admin Dashboard में **OneUptime स्वास्थ्य** उस सर्टिफ़िकेट की समाप्ति से 14 दिन पहले चेतावनी देता है जिसके साथ `HOST` दिया जाता है, और सर्वर एडमिन को ईमेल करता है। यह तब भी बताता है जब ingress इसके बजाय अपना अस्थायी सर्टिफ़िकेट देता है, जो तब होता है जब वह आपका सर्टिफ़िकेट कभी नहीं दे पाया, और यह भी कि कहाँ देखें।

[स्टैंडअलोन त्वरित शुरुआत](#स्टैंडअलोन-त्वरित-शुरुआत-न-क्लोन-न-nodejs) इसी तरह अपने ingress में `compose.quickstart.yml` के पास वाला `certs` फ़ोल्डर माउंट करती है: फ़ाइलें वहाँ कॉपी करें, वही पंक्तियाँ उसकी `.env` में रखें, और `docker compose -f compose.quickstart.yml up -d` चलाएँ। अगर फ़ोल्डर नहीं है, तो त्वरित शुरुआत के शुरू होते समय Docker उसे बना देता है, जिसका स्वामी Linux पर root होता है: बिना `sudo` के उसमें फ़ाइलें कॉपी करने के लिए, उसे पहले ख़ुद `mkdir certs` से बनाएँ। त्वरित शुरुआत में फ़ाइलें जाँचने के लिए `npm start` नहीं है: जब उसका ingress उन्हें नहीं देता, तो `docker compose -f compose.quickstart.yml logs ingress` बताता है कि क्यों।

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

आखिरी पंक्ति gRPC पर OTLP के पोर्ट को भी लूपबैक पते पर रखती है, जहाँ [आपकी प्रॉक्सी उस तक पहुँच सकती है](#अपनी-प्रॉक्सी-से-होकर)।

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

`config.env` ऊपर के चरणों की सेटिंग्स रखती है: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` और `TRUSTED_PROXY_HOPS=2`, जो Caddy और ingress को गिनता है। तब `npm run doctor -- --all` कहता है `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Nginx
```nginx title="/etc/nginx/conf.d/oneuptime.conf"
map $http_upgrade $oneuptime_connection_upgrade {
    default upgrade;
    ""      close;
}

server {
    listen 80;
    listen [::]:80;
    server_name oneuptime.example.com;
    return 301 https://$host$request_uri;
}

server {
    listen 443 ssl http2;
    listen [::]:443 ssl http2;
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

    # OpenTelemetry over gRPC.
    location /opentelemetry.proto.collector. {
        grpc_pass grpc://127.0.0.1:4317;
    }
}
```
सर्टिफ़िकेट के पाथ वे जगहें हैं जहाँ Certbot Let's Encrypt सर्टिफ़िकेट रखता है; अगर आपका सर्टिफ़िकेट कहीं और से आया है, तो उसके पाथ इस्तेमाल करें। `sudo nginx -t && sudo systemctl reload nginx` से फ़ाइल जाँचें और Nginx रीलोड करें।

Red Hat Enterprise Linux, उस पर बने सिस्टम जैसे Rocky Linux और AlmaLinux, और Fedora पर SELinux Nginx को OneUptime से कनेक्ट नहीं होने देता, और जब तक आप `sudo setsebool -P httpd_can_network_connect on` न चलाएँ, विज़िटर को **502 Bad Gateway** मिलता है।

`config.env` ऊपर के चरणों की सेटिंग्स रखती है: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` और `TRUSTED_PROXY_HOPS=2`, जो Nginx और ingress को गिनता है। तब `npm run doctor -- --all` कहता है `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Traefik
Traefik को इस सर्वर पर एक सेवा के रूप में, या `network_mode: host` वाले कंटेनर में चलाएँ, ताकि वह `127.0.0.1:8080` तक पहुँचे। उसका स्टैटिक कॉन्फ़िगरेशन entry points, एक certificate resolver और एक लंबा read timeout बताता है, और डायनेमिक कॉन्फ़िगरेशन की एक फ़ाइल `HOST` को OneUptime पर भेजती है:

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
Traefik सर्टिफ़िकेट ख़ुद लेता और रिन्यू करता है, होस्ट नाम आगे भेजता है, विज़िटर के भेजे किसी भी `X-Forwarded-Proto` और `X-Forwarded-For` की जगह अपने सेट करता है, और WebSocket कनेक्शन और MCP स्ट्रीम आगे जाने देता है। Traefik 3 से, वह ऐसा अनुरोध खत्म कर देता है जिसे उसने 60 सेकंड में नहीं पढ़ा, जैसे कोई लंबा अपलोड: `readTimeout` उसे OneUptime के अपने ingress के 300 सेकंड देता है। यह अनुरोध की बॉडी को सीमित नहीं करता, और OneUptime का ingress 50 MB से बड़ी बॉडी अस्वीकार करता है। Traefik का स्टैटिक कॉन्फ़िगरेशन बदलने के बाद उसे रीस्टार्ट करें; डायनेमिक फ़ाइल वह ख़ुद फिर से पढ़ लेता है।

OneUptime के ingress पर लगे Docker लेबल डायनेमिक फ़ाइल की जगह ले सकते हैं। इसके लिए स्टैटिक कॉन्फ़िगरेशन में `file` की जगह Docker को provider बताएँ, और जब Traefik कंटेनर में चलता हो, तो उसमें `/var/run/docker.sock` माउंट करें:

```yaml title="/etc/traefik/traefik.yml"
providers:
  docker:
    exposedByDefault: false
```

`docker-compose.override.yml` को `docker-compose.yml` के बगल में बनाएँ, या जो फ़ाइल आपके पास है उसमें यह जोड़ें; `npm start` और `npm run update` उसे पढ़ते हैं:

```yaml title="docker-compose.override.yml"
services:
  ingress:
    labels:
      - traefik.enable=true
      - traefik.http.routers.oneuptime.rule=Host(`oneuptime.example.com`)
      - traefik.http.routers.oneuptime.entrypoints=websecure
      - traefik.http.routers.oneuptime.tls.certresolver=letsencrypt
      - traefik.http.services.oneuptime.loadbalancer.server.port=7849
```

फिर `npm start` चलाएँ। Entry points, certificate resolver और read timeout स्टैटिक कॉन्फ़िगरेशन में ही रहते हैं, क्योंकि लेबल उन्हें तय नहीं कर सकते। `7849` वह पोर्ट है जिस पर ingress अपने कंटेनर के अंदर HTTP लेता है।

जब Traefik के आगे Cloudflare की प्रॉक्सी भी हो, तो entry point के `forwardedHeaders.trustedIPs` के नीचे Cloudflare के पते सूचीबद्ध करें, ताकि Traefik Cloudflare का भेजा विज़िटर का पता रखे, और `TRUSTED_PROXY_HOPS=3` सेट करें: Cloudflare, Traefik और ingress।

`config.env` ऊपर के चरणों की सेटिंग्स रखती है: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` और `TRUSTED_PROXY_HOPS=2`, जो Traefik और ingress को गिनता है। तब `npm run doctor -- --all` कहता है `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab HAProxy
HAProxy सर्टिफ़िकेट को, उसकी चेन के साथ, और उसकी कुंजी को एक ही फ़ाइल से पढ़ता है: `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`। `/etc/haproxy/haproxy.cfg` का `global` सेक्शन रखें, और उसके बाद, बाकी की जगह, ये सेक्शन रखें:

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
    bind :::80 v4v6
    http-request redirect scheme https code 301

frontend oneuptime_https
    bind :::443 v4v6 ssl crt /etc/haproxy/certs/oneuptime.example.com.pem alpn h2,http/1.1
    http-request set-header X-Forwarded-Proto https
    default_backend oneuptime

backend oneuptime
    server ingress 127.0.0.1:8080
```
`:::443 v4v6` विज़िटर को IPv6 और IPv4 दोनों पर स्वीकार करता है। HAProxy होस्ट नाम वैसे ही आगे भेजता है जैसे ब्राउज़र ने भेजा, `option forwardfor` विज़िटर का पता `X-Forwarded-For` में जोड़ता है, और `timeout tunnel` WebSocket कनेक्शन को शांत रहने के दौरान खुला रखता है। यह अनुरोध की बॉडी को सीमित नहीं करता, और OneUptime का ingress 50 MB से बड़ी बॉडी अस्वीकार करता है। `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy` से फ़ाइल जाँचें और HAProxy रीलोड करें।

`config.env` ऊपर के चरणों की सेटिंग्स रखती है: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` और `TRUSTED_PROXY_HOPS=2`, जो HAProxy और ingress को गिनता है। तब `npm run doctor -- --all` कहता है `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Apache
Debian और Ubuntu पर, साइट को जिन मॉड्यूल की ज़रूरत है, उन्हें चालू करें:

```bash
sudo a2enmod ssl http2 proxy proxy_http headers
```

```apache title="/etc/apache2/sites-available/oneuptime.conf"
<VirtualHost *:80>
    ServerName oneuptime.example.com
    Redirect permanent / https://oneuptime.example.com/
</VirtualHost>

<VirtualHost *:443>
    ServerName oneuptime.example.com
    Protocols h2 http/1.1

    SSLEngine on
    SSLCertificateFile    /etc/letsencrypt/live/oneuptime.example.com/fullchain.pem
    SSLCertificateKeyFile /etc/letsencrypt/live/oneuptime.example.com/privkey.pem

    # The host name the browser sent, the scheme, and the limits OneUptime's own ingress uses.
    ProxyPreserveHost On
    RequestHeader set X-Forwarded-Proto "https"
    ProxyTimeout 300
    LimitRequestBody 52428800

    # Some page addresses hold a name with a slash in it, such as qemu%2F100.
    AllowEncodedSlashes NoDecode

    # Everything goes to OneUptime, WebSocket connections included.
    ProxyPass        / http://127.0.0.1:8080/ nocanon upgrade=websocket
    ProxyPassReverse / http://127.0.0.1:8080/
</VirtualHost>
```
Apache विज़िटर का पता `X-Forwarded-For` में ख़ुद जोड़ता है। `upgrade=websocket` के लिए Apache 2.4.47 या नया चाहिए। सर्टिफ़िकेट के पाथ वहीं हैं जहाँ Certbot Let's Encrypt सर्टिफ़िकेट रखता है; अगर आपका सर्टिफ़िकेट कहीं और से आता है, तो उसके पाथ इस्तेमाल करें। `sudo a2ensite oneuptime && sudo apachectl configtest && sudo systemctl reload apache2` से साइट चालू करें और Apache रीलोड करें।

Red Hat Enterprise Linux, उस पर बने सिस्टम जैसे Rocky Linux और AlmaLinux, और Fedora पर SELinux Apache को OneUptime से कनेक्ट नहीं होने देता, और जब तक आप `sudo setsebool -P httpd_can_network_connect on` न चलाएँ, विज़िटर को **503 Service Unavailable** मिलता है।

`config.env` ऊपर के चरणों की सेटिंग्स रखती है: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` और `TRUSTED_PROXY_HOPS=2`, जो Apache और ingress को गिनता है। तब `npm run doctor -- --all` कहता है `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Cloudflare Tunnel
Cloudflare TLS को अपने edge पर खत्म करता है, और इस सर्वर पर `cloudflared` हर अनुरोध ingress तक लाता है, इसलिए इस सर्वर का कोई पोर्ट इंटरनेट के लिए खुला होना ज़रूरी नहीं। `cloudflared tunnel create oneuptime` से टनल बनाएँ, जो उसकी क्रेडेंशियल फ़ाइल लिखता है, और `cloudflared tunnel route dns oneuptime oneuptime.example.com` से `HOST` को उसकी ओर करें। फिर क्रेडेंशियल फ़ाइल को `/etc/cloudflared` में ले जाएँ, और `HOST` को ingress पर भेजें:

```yaml title="/etc/cloudflared/config.yml"
tunnel: <tunnel ID>
credentials-file: /etc/cloudflared/<tunnel ID>.json

ingress:
  - hostname: oneuptime.example.com
    service: http://localhost:8080
  - service: http_status:404
```
`cloudflared` को इस सर्वर पर एक सेवा के रूप में, या `network_mode: host` वाले कंटेनर में चलाएँ, ताकि वह `localhost:8080` तक पहुँचे, और फ़ाइल बदलने के बाद उसे रीस्टार्ट करें। अगर टनल को आप इसके बजाय Cloudflare के डैशबोर्ड से सँभालते हैं, तो वहीं `HOST` को सेवा `http://localhost:8080` पर रूट करें।

Cloudflare होस्ट नाम आगे भेजता है, `X-Forwarded-Proto` भेजता है, विज़िटर का पता `X-Forwarded-For` में जोड़ता है, और WebSocket कनेक्शन आगे जाने देता है। जब OneUptime किसी अनुरोध का जवाब देने में 100 सेकंड से ज़्यादा लेता है, तो वह उसे त्रुटि 524 के साथ खत्म कर देता है, जबकि OneUptime का अपना ingress 300 सेकंड इंतज़ार करता है। अपने Free और Pro प्लान पर वह 100 MB तक की अनुरोध बॉडी लेता है, जो OneUptime के ingress के 50 MB से ज़्यादा है।

Cloudflare केवल वही नाम आगे भेजता है जिन्हें वह देता है: अपने डोमेन पर स्थिति पृष्ठ, डैशबोर्ड और फ़ॉर्म टनल तक केवल आपके Cloudflare खाते के ज़ोन के रूप में पहुँचते हैं, हर एक आखिरी नियम के ऊपर अपने अलग नियम से टनल पर रूट किया हुआ, या Cloudflare for SaaS के कस्टम होस्टनेम के रूप में।

`config.env` ऊपर के चरणों की सेटिंग्स रखती है: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` और `TRUSTED_PROXY_HOPS=2`, जो Cloudflare और ingress को गिनता है, क्योंकि `cloudflared` `X-Forwarded-For` में कोई पता नहीं जोड़ता। तब `npm run doctor -- --all` कहता है `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab AWS ALB
Application Load Balancer AWS Certificate Manager के सर्टिफ़िकेट से TLS खत्म करता है, और हर अनुरोध इस सर्वर के पोर्ट 80 पर भेजता है। किसी दूसरी मशीन पर चलने वाली हर प्रॉक्सी की तरह, ऊपर का पहला चरण छोड़ दें: ingress पोर्ट 80 और 443 पर रहता है, और केवल लोड बैलेंसर का security group उन तक पहुँच सकता है। लोड बैलेंसर को इनके साथ सेट करें:

- प्रोटोकॉल `HTTP` और पोर्ट `80` वाला एक target group, जिसका target यह सर्वर हो, और पाथ `/status/live` पर health check, जिसका जवाब OneUptime होस्ट नाम चाहे जो हो, देता है।
- पोर्ट 443 पर `HTTPS` के लिए एक listener, आपके सर्टिफ़िकेट के साथ, जो target group पर भेजता है, और पोर्ट 80 पर `HTTP` के लिए एक, जो HTTPS पर रीडायरेक्ट करता है।
- लोड बैलेंसर के attributes में 60 की जगह 300 सेकंड का idle timeout, उतना ही जितनी देर OneUptime का अपना ingress अपने सबसे धीमे जवाबों का इंतज़ार करता है।

लोड बैलेंसर होस्ट नाम आगे भेजता है, `X-Forwarded-Proto` भेजता है, विज़िटर का पता `X-Forwarded-For` में जोड़ता है, और WebSocket कनेक्शन आगे जाने देता है। यह अनुरोध की बॉडी को सीमित नहीं करता, और OneUptime का ingress 50 MB से बड़ी बॉडी अस्वीकार करता है।

`config.env` उस चरण की सेटिंग्स रखती है जो OneUptime को बताता है कि वह प्रॉक्सी के पीछे है: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` और `TRUSTED_PROXY_HOPS=2`, जो लोड बैलेंसर और ingress को गिनता है। तब `npm run doctor -- --all` कहता है `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
:::

इनमें से हर एक `X-Forwarded-Proto` भेजता है, जो OneUptime को बताता है कि विज़िटर HTTPS पर आया। किसी भी दूसरी प्रॉक्सी को भी इसे भेजना होगा, वरना आपके कस्टम डोमेन पर स्थिति पृष्ठ और डैशबोर्ड की साइन-इन कुकी HTTPS पर नहीं रखी जातीं।

#### प्रॉक्सी के ज़रिए अपना इंस्टेंस खोलें

`https://oneuptime.example.com` खोलें। आपको OneUptime का साइन-इन पेज दिखना चाहिए, जो आपकी प्रॉक्सी के सर्टिफ़िकेट के साथ दिया गया हो।
:::

> [!NOTE]
> OpenTelemetry भी आपकी प्रॉक्सी से होकर OneUptime तक पहुँचता है: HTTP पर `/otlp` से, और gRPC पर वैसे, जैसा [अपनी प्रॉक्सी से होकर](#अपनी-प्रॉक्सी-से-होकर) बताता है।

### प्रोब, एजेंट और CLI को फ़ायरवॉल से गुज़रने दें

OneUptime के आगे लगा वेब एप्लिकेशन फ़ायरवॉल, जैसे Cloudflare का या AWS WAF, उन अनुरोधों को लौटा सकता है जो किसी ब्राउज़र से नहीं आते। OneUptime के प्रोग्राम हर अनुरोध के `User-Agent` हेडर में अपना नाम बताते हैं, इसलिए आप ऐसा नियम लिख सकते हैं जो उन्हें गुज़रने दे:

| प्रोग्राम | `User-Agent` |
| --- | --- |
| [प्रोब](/docs/probe/custom-probe) | `OneUptime-Probe/19.0.0` |
| आपके [सर्वरों](/docs/monitor/server-monitor), [Docker होस्ट](/docs/telemetry/docker-host) और [Kubernetes क्लस्टरों](/docs/telemetry/kubernetes-agent) पर एजेंट | `OneUptime-Agent/19.0.0` |
| Kubernetes का AI एजेंट | `oneuptime-kubernetes-ai-agent/19.0.0` |
| बाकी [बुनियादी ढांचे के AI एजेंट](/docs/ai/infrastructure-ai-agents) | `oneuptime-resource-ai-agent/19.0.0` |
| [Runners](/docs/runbooks/agents) | `OneUptime-Runner/19.0.0` |
| [CLI](/docs/cli/index) | `OneUptime-CLI/19.0.0` |
| [SIP वॉइस गेटवे](/docs/self-hosted/air-gapped-sms-and-calls) | `OneUptime-SipVoiceGateway/19.0.0` |
| `npm run doctor`, `oneuptime backup-check-in` | `OneUptime/19.0.0` |

हर नाम का मिलान उसके स्लैश तक करें: उसके बाद का संस्करण हर रिलीज़ के साथ बदलता है। ये नाम कोई भी भेज सकता है, इसलिए नियम केवल बॉट और ब्राउज़र की जाँचें छोड़े; हर प्रोग्राम की कुंजी OneUptime खुद जाँचता है। OpenTelemetry Collectors और SDK अपने नाम भेजते हैं, और प्रोब जो [दूसरे सिस्टमों के लिए आगे भेजता है](/docs/probe/incoming-request-ingress) उसमें भेजने वाले का `User-Agent` बना रहता है।

### अपनी प्रॉक्सी के पीछे कस्टम डोमेन

अपने डोमेन पर स्थिति पृष्ठ, डैशबोर्ड और फ़ॉर्म भी आपकी प्रॉक्सी से होकर OneUptime तक पहुँचते हैं, इसलिए प्रॉक्सी को उनमें से हर डोमेन HTTPS पर देना होगा। दो सेटअप यह करते हैं, जब कोई डोमेन जोड़ता है तब प्रॉक्सी में कोई बदलाव किए बिना, और केवल उस डोमेन के लिए जिसका CNAME रिकॉर्ड OneUptime ने सत्यापित कर लिया है:

| | Caddy सर्टिफ़िकेट ऑर्डर करता है | HAProxy डोमेन को OneUptime पर आगे भेजता है |
| --- | --- | --- |
| **डोमेन का सर्टिफ़िकेट कौन ऑर्डर करता है** | Caddy, जब कोई पहली बार डोमेन खोलता है | OneUptime, Let's Encrypt से, डोमेन सत्यापित होते ही |
| **HOST का सर्टिफ़िकेट** | Caddy का | आपकी प्रॉक्सी का |
| **सेटिंग्स** | ऊपर के चरणों वाली | `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt`, `INGRESS_PROXY_PROTOCOL=true`, `TRUSTED_PROXY_HOPS=1` |

Nginx इनमें से कुछ नहीं करता: वह कोई सर्टिफ़िकेट ऑर्डर नहीं करता, और जब वह `HOST` के लिए TLS खत्म करता है, तब वह दूसरे नामों को पूरा आगे भेजते हुए हर विज़िटर का नाम OneUptime को नहीं बता सकता। Nginx के पीछे, हर डोमेन के लिए उसके **और फ़ील्ड** के नीचे एक सर्टिफ़िकेट अपलोड करें, या इसके बजाय OneUptime के आगे Caddy या HAProxy लगाएँ।

#### Caddy को सर्टिफ़िकेट ऑर्डर करने दें

जिस नाम का Caddy के पास कोई सर्टिफ़िकेट नहीं है, उसके लिए सर्टिफ़िकेट ऑर्डर करने से पहले Caddy OneUptime से पूछता है। `GET /status-page-api/custom-domain-allowed?domain=<name>` ऐसे स्थिति पृष्ठ, डैशबोर्ड या फ़ॉर्म के डोमेन के लिए `200` जवाब देता है जिसका CNAME रिकॉर्ड OneUptime ने सत्यापित कर लिया है, और किसी भी दूसरे नाम के लिए `404`, ताकि कोई भी Caddy से अपने नामों के लिए सर्टिफ़िकेट ऑर्डर न करवा सके। ऊपर के चरणों वाली Caddyfile को इससे बदलें:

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

Caddy रीलोड करें, उदाहरण के लिए `sudo systemctl reload caddy` से। `config.env` ऊपर के चरणों की सेटिंग्स रखती है, `TRUSTED_PROXY_HOPS=2` समेत: Caddy विज़िटर के भेजे किसी भी `X-Forwarded-For` को उस पते से बदल देता है जो उसे दिखता है।

नए सत्यापित डोमेन पर पहली विज़िट कुछ सेकंड इंतज़ार करती है, जब तक Caddy उसका सर्टिफ़िकेट ऑर्डर करता है। पिछले एक मिनट में सत्यापित डोमेन मिनट पूरा होने तक `404` जवाब दे सकता है, क्योंकि OneUptime हर जवाब एक मिनट तक रखता है। Caddy हर नाम वैसे ही आगे भेजता है जैसे ब्राउज़र ने भेजा, इसलिए OneUptime उस डोमेन का स्थिति पृष्ठ, डैशबोर्ड या फ़ॉर्म देता है।

#### HAProxy से डोमेन को OneUptime पर आगे भेजें

यहाँ HAProxy `HOST` के लिए TLS अपने सर्टिफ़िकेट से खत्म करता है, और हर दूसरा नाम पूरा का पूरा OneUptime के ingress पर भेज देता है, जो हर डोमेन का सर्टिफ़िकेट Let's Encrypt से ऑर्डर करता है और उसे देता है, जैसे आगे कोई प्रॉक्सी न होने पर करता है। पूरे आगे भेजे गए कनेक्शन में कोई `X-Forwarded-For` नहीं होता जिसमें प्रॉक्सी विज़िटर को जोड़ सके, इसलिए HAProxy इसके बजाय हर विज़िटर का नाम PROXY प्रोटोकॉल से बताता है, ingress तक खोले गए हर कनेक्शन पर, `HOST` वाले समेत। फिर ingress वह इकलौती `X-Forwarded-For` प्रविष्टि जोड़ता है जिसे OneUptime गिनता है, इसलिए `TRUSTED_PROXY_HOPS` वापस `1` पर आ जाता है।

ingress को HAProxy के कनेक्शन OneUptime के Docker नेटवर्क के गेटवे से आते दिखते हैं। उसका पता प्रिंट करें:

```bash
docker network ls --quiet --filter name=_oneuptime | xargs docker network inspect --format '{{range .IPAM.Config}}{{.Gateway}} {{end}}'
```

इसे `config.env` में, `172.18.0.1` की जगह, ऊपर के चरणों की सेटिंग्स के साथ रखें:

```ini title="config.env"
TRUSTED_PROXY_HOPS=1
CUSTOM_DOMAIN_CERTIFICATES=letsencrypt
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=172.18.0.1
```

HAProxy `HOST` का सर्टिफ़िकेट, उसकी चेन के साथ, और उसकी कुंजी एक ही फ़ाइल से पढ़ता है: `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`।

```text title="/etc/haproxy/haproxy.cfg"
defaults
    timeout connect 5s
    timeout client  300s
    timeout server  300s
    timeout tunnel  1h

# Port 80: HOST goes to HTTPS. Every other name goes on to OneUptime,
# which answers Let's Encrypt's checks of the custom domains there.
frontend oneuptime_http
    bind :::80 v4v6
    mode http
    http-request redirect scheme https code 301 if { hdr(host) -i oneuptime.example.com }
    default_backend oneuptime_ingress_http

# Port 443: TLS for HOST ends at HAProxy. Every other name passes on whole.
frontend oneuptime_https
    bind :::443 v4v6
    mode tcp
    tcp-request inspect-delay 5s
    tcp-request content accept if { req.ssl_hello_type 1 }
    use_backend oneuptime_host_tls if { req.ssl_sni -i oneuptime.example.com }
    default_backend oneuptime_ingress_tls

backend oneuptime_host_tls
    mode tcp
    server host abns@oneuptime_host send-proxy-v2

frontend oneuptime_host
    bind abns@oneuptime_host accept-proxy ssl crt /etc/haproxy/certs/oneuptime.example.com.pem alpn h2,http/1.1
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

`haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy` से फ़ाइल जाँचें और HAProxy रीलोड करें, फिर `npm start` चलाएँ। अब ingress पोर्ट 8080 और 8443 पर केवल वही कनेक्शन लेता है जो PROXY प्रोटोकॉल से खुलते हैं, और `npm start`, `npm run doctor` और साथ आने वाला प्रोब इसके बजाय उस तक `127.0.0.1:7848` पर पहुँचते हैं ([PROXY प्रोटोकॉल भेजने वाले लोड बैलेंसर के पीछे](#proxy-प्रोटोकॉल-भेजने-वाले-लोड-बैलेंसर-के-पीछे) देखें)।

तब `npm run doctor -- --all` कहता है `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.` कोई कस्टम डोमेन सत्यापित होने के 15 मिनट के भीतर अपने Let's Encrypt सर्टिफ़िकेट के साथ दिया जाने लगता है: उसका स्थिति कॉलम बताता है कि कब।

## gRPC पर OTLP भेजें

ingress सर्वर के पोर्ट 4317 पर, जो OpenTelemetry का डिफ़ॉल्ट है, बिना TLS के gRPC पर OTLP लेता है, जहाँ `config.env` में `ONEUPTIME_OTLP_GRPC_PORT` उसे प्रकाशित करता है। एक्सपोर्टर को TLS बंद करके `oneuptime.example.com:4317` की ओर करें, और अपनी इंजेशन कुंजी `x-oneuptime-token` हेडर में भेजें। OpenTelemetry Collector में:

```yaml title="otel-collector-config.yaml"
exporters:
  otlp:
    endpoint: oneuptime.example.com:4317
    tls:
      insecure: true
    headers:
      x-oneuptime-token: YOUR_ONEUPTIME_INGESTION_KEY
```

TLS के बिना, एक्सपोर्टर और OneUptime के बीच के नेटवर्क पर कोई भी इंजेशन कुंजी और टेलीमेट्री पढ़ सकता है, इसलिए पोर्ट 4317 ऐसे नेटवर्क पर इस्तेमाल करें जिस पर आप भरोसा करते हैं। इंटरनेट पर gRPC को TLS पर भेजें: पोर्ट 443 पर, जब OneUptime अपना पता ख़ुद HTTPS पर देता है, Let's Encrypt के सर्टिफ़िकेट (`PROVISION_SSL=true`) या [आपके अपने सर्टिफ़िकेट](#अपना-ख़ुद-का-सर्टिफ़िकेट-इस्तेमाल-करें) (`SSL_CERTIFICATE_FILE`) के साथ, या अपनी प्रॉक्सी से होकर।

### अपनी प्रॉक्सी से होकर

आपकी प्रॉक्सी TLS खत्म करती है, इसलिए एक्सपोर्टर `insecure: true` के बिना, TLS पर `oneuptime.example.com:443` पर भेजते हैं। [अपनी ख़ुद की रिवर्स प्रॉक्सी इस्तेमाल करें](#अपनी-ख़ुद-की-रिवर्स-प्रॉक्सी-इस्तेमाल-करें) में दिखाए तरीके से सेट करने पर Caddy, Traefik, HAProxy और Apache gRPC को बाकी सबके साथ आगे भेजते हैं। Nginx डिफ़ॉल्ट रूप से trailers आगे नहीं भेजता, और gRPC उन्हीं में बताता है कि OneUptime ने टेलीमेट्री ली या नहीं, इसलिए उसका कॉन्फ़िगरेशन gRPC को बिना TLS के HTTP/2 के रूप में पोर्ट 4317 पर भेजता है।

किसी भी दूसरी प्रॉक्सी को एक्सपोर्टर से HTTP/2 लेना होगा, और या तो trailers आगे भेजने होंगे, या `/opentelemetry.proto.collector.` से शुरू होने वाले पाथ भी पोर्ट 4317 पर भेजने होंगे। जब प्रॉक्सी किसी दूसरी मशीन पर हो, तो यह `127.0.0.1:4317` की बजाय इस सर्वर का पोर्ट 4317 है: केवल प्रॉक्सी को उस तक पहुँचने दें।

### पोर्ट बंद करें

`config.env` में सेटिंग ख़ाली छोड़ें, और `npm start` चलाएँ:

```ini title="config.env"
ONEUPTIME_OTLP_GRPC_PORT=
```

HTTP पर OTLP `ONEUPTIME_HTTP_PORT` पर काम करता रहता है। इस सेटिंग से पहले की `config.env` में इसकी कोई पंक्ति नहीं होती, इसलिए पोर्ट तब तक बंद रहता है जब तक `npm run update` वह पंक्ति नहीं जोड़ता। `NGINX_HTTP2=off` इस पोर्ट पर भी gRPC बंद कर देता है।

`npm run doctor` पोर्ट पर बिना कुंजी का एक कॉल भेजता है, जैसे कोई एक्सपोर्टर भेजेगा, और बताता है कि OneUptime उसका जवाब देता है या नहीं।

## विज़िटर के पते

OneUptime हर विज़िटर को उस पते से गिनता है जिससे वह कनेक्ट होता है: साइन-इन की सीमाएँ, प्रति पता बाकी सीमाएँ, और स्थिति पृष्ठ और डैशबोर्ड की IP अनुमति-सूचियाँ, सभी इसे पढ़ती हैं। तीन सेटअप में उस पते को विज़िटर का अपना पता बनाने के लिए एक सेटिंग चाहिए:

| सेटअप | सेटिंग |
| --- | --- |
| लोग IPv6 से OneUptime तक पहुँचते हैं, उदाहरण के लिए `AAAA` रिकॉर्ड के ज़रिए | OneUptime के नेटवर्क पर IPv6, `docker-compose.override.yml` में |
| OneUptime के सामने आपकी अपनी रिवर्स प्रॉक्सी है | `TRUSTED_PROXY_HOPS=2`, और ingress `127.0.0.1` पर प्रकाशित ([अपनी ख़ुद की रिवर्स प्रॉक्सी इस्तेमाल करें](#अपनी-ख़ुद-की-रिवर्स-प्रॉक्सी-इस्तेमाल-करें) देखें) |
| आगे ऐसा लोड बैलेंसर है जो हर कनेक्शन ख़ुद खत्म करता है: DigitalOcean का, Hetzner का, Linode NodeBalancer, AWS Classic Load Balancer, HAProxy | `INGRESS_PROXY_PROTOCOL=true`, लोड बैलेंसर के पतों के साथ ([PROXY प्रोटोकॉल भेजने वाले लोड बैलेंसर के पीछे](#proxy-प्रोटोकॉल-भेजने-वाले-लोड-बैलेंसर-के-पीछे) देखें) |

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

### PROXY प्रोटोकॉल भेजने वाले लोड बैलेंसर के पीछे

जो लोड बैलेंसर हर कनेक्शन ख़ुद खत्म करता है, वह हर विज़िटर को अपने ही पते से OneUptime तक भेजता है, इसलिए OneUptime उन सभी को एक ही विज़िटर गिनता है। ऐसे ज़्यादातर लोड बैलेंसर PROXY प्रोटोकॉल भेज सकते हैं, जो हर कनेक्शन की शुरुआत में विज़िटर का नाम बताता है: DigitalOcean और Hetzner की लोड बैलेंसर सेटिंग्स में यह **Proxy Protocol** नाम का एक स्विच है, और Linode NodeBalancer पर हर पोर्ट के कॉन्फ़िगरेशन का **Proxy Protocol**।

इसे लोड बैलेंसर पर और `config.env` में एक साथ चालू करें। इसके चालू रहने पर, जहाँ `ONEUPTIME_HTTP_PORT`, `STATUS_PAGE_HTTPS_PORT` और `ONEUPTIME_OTLP_GRPC_PORT` ingress को प्रकाशित करते हैं, वहाँ वह केवल वही कनेक्शन लेता है जो PROXY प्रोटोकॉल से खुलते हैं, और बाकी सबको गिरा देता है:

```ini title="config.env"
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=10.0.0.0/8
```

`INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES` वे पते हैं जिनसे लोड बैलेंसर इस सर्वर से कनेक्ट होता है, कॉमा से अलग किए हुए: उसके निजी नेटवर्क की रेंज, या उसके अपने पते। OneUptime विज़िटर का पता PROXY प्रोटोकॉल से केवल उन्हीं से आए कनेक्शन पर लेता है, और कहीं और से आया कनेक्शन अपना पता रखता है। फिर `npm start` चलाएँ, जो स्विच चालू होने और कोई पता न होने पर रुक जाता है।

अपने क्लाउड प्रदाता के फ़ायरवॉल से, लोड बैलेंसर के अलावा किसी को भी उन पोर्ट तक न पहुँचने दें: जो कोई आपके भरोसेमंद पते से उन तक पहुँचता है, वह किसी भी पते को अपना बता सकता है।

इस सर्वर के अपने अनुरोध, साथ आने वाले प्रोब से, `npm start` को खत्म करने वाली जाँच से और `npm run doctor` से, `127.0.0.1:7848` पर जाते हैं, जहाँ इसके चालू रहने पर ingress उन्हें बिना PROXY प्रोटोकॉल के लेता है; `npm start` प्रोब को वहीं भेजता है, और यह बताता है। `TRUSTED_PROXY_HOPS` को वैसा ही रखें: PROXY प्रोटोकॉल भेजने वाला लोड बैलेंसर कोई `X-Forwarded-For` नहीं जोड़ता।

[स्टैंडअलोन त्वरित शुरुआत](#स्टैंडअलोन-त्वरित-शुरुआत-न-क्लोन-न-nodejs) दोनों सेटिंग्स अपनी `.env` में लेती है। उसका प्रोब ingress तक त्वरित शुरुआत के अपने नेटवर्क पर उसके नाम से पहुँचता है, इसलिए वहाँ भी उसी `.env` में `GLOBAL_PROBE_1_ONEUPTIME_URL=http://ingress:7848` से उसे उस पोर्ट की ओर करें जो बिना PROXY प्रोटोकॉल के अनुरोध लेता है: वरना वह डिस्कनेक्टेड दिखाता है और कोई मॉनिटर नहीं चलाता।

इसे बंद करने के लिए, `config.env` में `INGRESS_PROXY_PROTOCOL` ख़ाली करें, लोड बैलेंसर पर इसे बंद करें, और `npm start` चलाएँ।

जब कई लोग एक ही निजी नेटवर्क पते से साइन इन करते हैं, तो Admin Dashboard का **OneUptime स्वास्थ्य** पेज यह बताता है, और वह सेटिंग भी जो इसे बदलती है।

## आउटबाउंड प्रॉक्सी के पीछे

जब यह सर्वर इंटरनेट तक केवल किसी प्रॉक्सी से होकर पहुँचता है, तो OneUptime के तीन हिस्सों को उसकी ज़रूरत होती है। हर हिस्सा उसे अपनी अलग जगह से लेता है:

| इंटरनेट तक क्या पहुँचता है | उसकी प्रॉक्सी कहाँ सेट होती है |
| --- | --- |
| OneUptime का app और ग्लोबल Runner, और स्केल ओवरले के वर्कर, क्रिटिकल वर्कर और टेलीमेट्री राइटर: ईमेल और SMS प्रदाता, Slack, Microsoft Teams, वेबहुक, LLM प्रदाता और Let's Encrypt | `config.env` में `HTTPS_PROXY`, `HTTP_PROXY` और `NO_PROXY` |
| प्रोब, उन साइटों के लिए जिनकी वह निगरानी करता है | `config.env` में `GLOBAL_PROBE_1_HTTPS_PROXY_URL`, `GLOBAL_PROBE_1_HTTP_PROXY_URL` और `GLOBAL_PROBE_1_NO_PROXY` |
| Docker, जब वह OneUptime की इमेज पुल करता है | Docker डेमन की अपनी प्रॉक्सी |

कुछ भी पुल करने से पहले, `npm start` तब चेतावनी देता है जब कोई प्रॉक्सी सेट हो पर Docker डेमन की कोई प्रॉक्सी न हो, और तब जब आपके शेल में ऐसी प्रॉक्सी हो जिसका नाम `config.env` नहीं देती।

:::steps
### config.env में प्रॉक्सी सेट करें

```bash title="config.env"
HTTPS_PROXY=http://proxy.corp.example:3128
HTTP_PROXY=http://proxy.corp.example:3128
NO_PROXY=.corp.example,10.0.0.0/8
```

उपयोगकर्ता नाम और पासवर्ड URL में, प्रतिशत-एन्कोड करके, जाते हैं: पासवर्ड `p@ss` के लिए `http://user:p%40ss@proxy.corp.example:3128`। प्रॉक्सी को ऐसे पते से बताएँ जिस तक कंटेनर पहुँचते हैं। कंटेनर के अंदर, `127.0.0.1` और `localhost` ख़ुद कंटेनर हैं, यह सर्वर नहीं।

OneUptime की अपनी सेवाओं तक हमेशा सीधे पहुँचा जाता है। `NO_PROXY` उन बाकी होस्ट के नाम देता है जिन तक सीधे पहुँचना है, कॉमा से अलग किए हुए: कोई नाम, `.corp.example` जैसा प्रत्यय, या `10.0.0.0/8` जैसी रेंज। इन पंक्तियों से पहले की `config.env` में ये नहीं होतीं: `npm run update` इन्हें जोड़ता है।

### Docker डेमन को प्रॉक्सी दें

Linux पर, Docker की सेवा के लिए एक drop-in खोलें:

```bash
sudo systemctl edit docker
```

ये पंक्तियाँ जोड़ें और सहेजें:

```ini
[Service]
Environment="HTTPS_PROXY=http://proxy.corp.example:3128"
Environment="HTTP_PROXY=http://proxy.corp.example:3128"
Environment="NO_PROXY=localhost,127.0.0.1"
```

Docker रीस्टार्ट करें। उसके रीस्टार्ट होने के दौरान OneUptime के कंटेनर रुक जाते हैं:

```bash
sudo systemctl restart docker
```

अब `docker info` प्रॉक्सी को `HTTP Proxy` और `HTTPS Proxy` के रूप में दिखाता है। Docker Desktop पर, इसे इसके बजाय Docker Desktop की अपनी सेटिंग्स में, Resources और फिर Proxies के नीचे, सेट करें।

### प्रॉक्सी के साथ OneUptime शुरू करें

```bash
npm start
```

कंटेनर प्रॉक्सी के साथ फिर से बनाए जाते हैं। `docker compose restart` `config.env` को फिर से नहीं पढ़ता।
:::

सर्वर क्या इस्तेमाल करता है, यह देखने के लिए Admin Dashboard में सपोर्ट बंडल खोलें। उसका `outboundProxy` प्रॉक्सी को होस्ट और पोर्ट से बताता है, उसका उपयोगकर्ता नाम या पासवर्ड कभी नहीं, और उन होस्ट की सूची देता है जिन तक `NO_PROXY` चाहे जो कहे, सीधे पहुँचा जाता है। कौन-से कनेक्शन प्रॉक्सी इस्तेमाल करते हैं, यह [निजी नेटवर्क पहुँच](/docs/self-hosted/private-network-access#आउटबाउंड-प्रॉक्सी-के-पीछे) में देखें।

## अपने खुद के प्रमाणपत्र प्राधिकरण पर भरोसा करें

OneUptime सार्वजनिक प्रमाणपत्र प्राधिकरणों पर भरोसा करता है। जिस सर्वर का सर्टिफ़िकेट आपके अपने प्रमाणपत्र प्राधिकरण ने हस्ताक्षरित किया है, उसे तब तक अस्वीकार किया जाता है जब तक OneUptime उस प्राधिकरण पर भी भरोसा न करे: कोई SMTP रिले, SSO प्रदाता, वेबहुक, कोई साइट जिसकी आप निगरानी करते हैं, या TLS की जाँच करने वाली प्रॉक्सी। एक सेटिंग OneUptime के हर हिस्से से उस पर भरोसा करवाती है।

:::steps
### सर्टिफ़िकेट सर्वर पर रखें

अपने प्रमाणपत्र प्राधिकरण का सर्टिफ़िकेट OneUptime फ़ोल्डर के `certs` फ़ोल्डर में कॉपी करें, और सर्वर के हर उपयोगकर्ता को उसे पढ़ने दें:

```bash
cp /path/to/corp-root-ca.pem certs/ca-certificates.pem
chmod 644 certs/ca-certificates.pem
```

फ़ाइल PEM रूप में है: वह `-----BEGIN CERTIFICATE-----` से शुरू होती है। कई प्राधिकरणों पर भरोसा करने के लिए, उनके सर्टिफ़िकेट फ़ाइल में एक के बाद एक रखें। DER रूप का सर्टिफ़िकेट `openssl x509 -inform der -in ca.crt -out ca.pem` से बदला जाता है। Git `certs` फ़ोल्डर में आपकी फ़ाइलों को नहीं छूता।

### config.env में फ़ाइल का नाम दें

```bash title="config.env"
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

जो पाथ `/` से शुरू नहीं होता, उसे OneUptime फ़ोल्डर से पढ़ा जाता है। इस सेटिंग से पहले की `config.env` में यह पंक्ति नहीं होती: `npm run update` इसे जोड़ता है।

### अपने प्रमाणपत्र प्राधिकरण के साथ OneUptime शुरू करें

```bash
npm start
```

`npm start` पहले फ़ाइल की जाँच करता है। फ़ाइल न मिलने पर या उसमें कोई सर्टिफ़िकेट न होने पर यह रुक जाता है, और बताता है कि OneUptime कितने प्रमाणपत्र प्राधिकरणों पर भरोसा करता है।
:::

Docker Compose यह फ़ाइल, केवल पढ़ने के लिए, app, ingress, प्रोब और ग्लोबल Runner में माउंट करता है, और स्केल ओवरले के वर्कर, क्रिटिकल वर्कर और टेलीमेट्री राइटर में भी। इनमें से हर एक सार्वजनिक प्रमाणपत्र प्राधिकरणों के अलावा इस पर भी भरोसा करता है: ईमेल, सिंगल साइन-ऑन, वेबहुक, LLM प्रदाता, Let's Encrypt या [आपके अपने ACME सर्वर](#किसी-दूसरे-acme-सर्वर-से-या-dns-पर-सर्टिफ़िकेट-मँगाएँ) के लिए, और हर मॉनिटर के लिए। शुरू होते समय प्रोब इसे सिंथेटिक मॉनिटर के ब्राउज़र को भी देते हैं। [स्टैंडअलोन त्वरित शुरुआत](#स्टैंडअलोन-त्वरित-शुरुआत-न-क्लोन-न-nodejs) इसे इसी तरह अपने app, ingress, प्रोब, ग्लोबल Runner और doctor में माउंट करती है: इसे उसकी `.env` में, उस फ़ोल्डर के हिसाब से जिसमें `compose.quickstart.yml` है, नाम दें, जैसे `TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem`, फिर `docker compose -f compose.quickstart.yml up -d` चलाएँ। इसमें फ़ाइल जाँचने के लिए `npm start` नहीं है: फ़ाइल न होने पर, शुरुआत किसी भी कंटेनर को बदलने से पहले रुक जाती है।

हर कंटेनर शुरू होते समय फ़ाइल पढ़ता है। फ़ाइल की सामग्री बदलने के बाद, OneUptime रीस्टार्ट करें:

```bash
npm stop
npm start
```

`config.env` में `NODE_EXTRA_CA_CERTS` और `NODE_TLS_REJECT_UNAUTHORIZED` किसी कंटेनर तक नहीं पहुँचते, इसलिए वे कुछ नहीं बदलते: `npm run doctor` उन्हें पाने पर यह बताता है। ऐसे सर्वर तक पहुँचने के लिए सर्टिफ़िकेट की जाँच बंद न करें। तब नेटवर्क पर कोई भी वह पढ़ और बदल सकता है जो OneUptime भेजता है।

`TWILIO_CA_BUNDLE`, जब सेट हो, उन्हीं प्रमाणपत्र प्राधिकरणों के नाम देता है जिन पर Twilio को भेजे गए OneUptime के अनुरोध भरोसा करते हैं: न सार्वजनिक प्राधिकरण, न आपके। इसे ख़ाली छोड़ें, तो वे अनुरोध दोनों पर भरोसा करते हैं।

Admin Dashboard में **OneUptime स्वास्थ्य** आपके किसी प्रमाणपत्र प्राधिकरण की समाप्ति से 30 दिन पहले चेतावनी देता है, और बताता है जब कोई समाप्त हो चुका हो या फ़ाइल पढ़ी न जा सके। सपोर्ट बंडल उन्हें `trustedCaCertificates` में सूचीबद्ध करता है: हर एक का नाम, जारीकर्ता, समाप्ति तिथि और फ़िंगरप्रिंट, फ़ाइल ख़ुद कभी नहीं।

## प्रोडक्शन चेकलिस्ट

Docker Compose एक सर्वर पर हर सेवा की एक ही कॉपी चलाता है, जो छोटी टीमों और होमलैब के लिए ठीक है। इस पर निर्भर होने से पहले यह सूची देख लें।

| क्षेत्र | क्या करें |
| --- | --- |
| **सीक्रेट** | `config.env` का कोई भी मान अब `please-change-this-to-random-value` प्लेसहोल्डर नहीं है। देखें [रैंडम सीक्रेट बनाएँ](#रैंडम-सीक्रेट-बनाएँ), और जो इंस्टॉलेशन प्लेसहोल्डर वाले `DATABASE_PASSWORD` के साथ शुरू हुआ, उसके लिए [डेटाबेस पासवर्ड बदलें](#डेटाबेस-पासवर्ड-बदलें)। `config.env` सिर्फ़ आप पढ़ सकते हैं: जब सर्वर के दूसरे उपयोगकर्ता उसे पढ़ सकते हैं, तो `npm run doctor` यह बताता है, और `npm run doctor -- --fix` इसे बदल देता है। देखें [अपने सीक्रेट स्टोर में सीक्रेट रखें](/docs/self-hosted/hardening#सीक्रेट-अपने-सीक्रेट-स्टोर-में-रखें)। |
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

कुंजी को, या SSH खाते को, वहाँ फ़ाइलें लिखनी, पढ़नी, सूचीबद्ध करनी और हटानी होती हैं। `npm run doctor` इनमें से हर काम एक टेस्ट फ़ाइल से करता है, और बताता है कि कौन-सा विफल हुआ, ताकि कोई गलती रात के बैकअप से पहले दिख जाए। कुंजियाँ और पासफ़्रेज़ कभी दिखाए नहीं जाते, न `Backups/backup.log` में लिखे जाते हैं। नीचे बताया गया ClickHouse एक्सपोर्ट, जिसे `--with-clickhouse` लिखता है, अपने डंप के साथ कॉपी होता है: उसकी हर फ़ाइल जाँची जाती है कि वहाँ उसका साइज़ यहाँ जितना ही है, और वह वहाँ डंप के साथ हटा दिया जाता है। `File(...)` में लिखा ClickHouse का नेटिव बैकअप कॉपी नहीं होता: वह इसी सर्वर पर, `oneuptime_clickhouse` वॉल्यूम में रहता है। उसे भी सर्वर से बाहर रखने के लिए, उसे `S3(...)` में लिखें, या `--with-clickhouse` इस्तेमाल करें।

जब कोई कॉपी विफल होती है, तो बैकअप `Backups` फ़ोल्डर में रहता है, रन कारण बताता है और एक त्रुटि के साथ ख़त्म होता है, और सर्वर सेटअप बैकअप को विफल दिखाता है: वह बताता है कि पिछला बैकअप सर्वर से बाहर कॉपी नहीं हुआ। वरना सर्वर सेटअप बताता है कि पिछला बैकअप सर्वर से बाहर कॉपी हुआ, या सिर्फ़ इसी सर्वर पर है। जो ClickHouse एक्सपोर्ट पूरा कॉपी नहीं होता, वह भी विफल कॉपी है, और उसका जितना हिस्सा कॉपी हुआ था वह वहाँ हटा दिया जाता है। जब ClickHouse वाला हिस्सा `File(...)` में लिखा नेटिव बैकअप होता है, तो सर्वर सेटअप बताता है कि बैकअप सर्वर से बाहर कॉपी हुआ, सिवाय उसके ClickHouse वाले हिस्से के।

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

PostgreSQL रीस्टोर करने के लिए PostgreSQL चालू रखें और `config.env` में `DATABASE_RESTORE_*` सेट करें (`DATABASE_RESTORE_PASSWORD` ख़ाली छोड़ने पर `DATABASE_PASSWORD` इस्तेमाल होता है)। फिर `npm run restore` (या `bash restore.sh`) चलाएँ: यह `Backups` फ़ोल्डर का सबसे नया बैकअप रीस्टोर करता है, और पूछने से पहले दिखाता है कि वह बैकअप कब बना, कितना पुराना है, उसका आकार और उसे बनाने वाला संस्करण, और पाँच सबसे नए बैकअप की सूची देता है। कोई दूसरा बैकअप रीस्टोर करने के लिए उसका नाम दें: `npm run restore -- db-2026-12-01T0215Z-v18.3.0.backup`, या `DATABASE_RESTORE_FILENAME` को उसके नाम पर सेट करें। किसी पुरानी रिलीज़ के `db-<day of the month>.backup` नाम वाले बैकअप भी इसी तरह रीस्टोर होते हैं। पूछने से पहले यह भी जाँचा जाता है कि `ENCRYPTION_SECRET` वही कुंजी है जिससे बैकअप एन्क्रिप्ट हुआ था, और न होने पर यह रुक जाता है: `ENCRYPTION_SECRET` को वही मान दें जो बैकअप बनाने वाले इंस्टॉलेशन पर था, फिर इसे दोबारा चलाएँ। जो बैकअप `ENCRYPTION_SECRET` के रोटेशन के दौरान बना था, उसे उस रोटेशन की दोनों कुंजियाँ चाहिए, वैसे ही जैसे वे उसे बनाने वाले इंस्टॉलेशन पर थीं: नई कुंजी `ENCRYPTION_SECRET` के रूप में, और जिस कुंजी की जगह उसने ली, वह `ENCRYPTION_SECRET_PREVIOUS` के रूप में।

रीस्टोर ख़ुद OneUptime को रोकता है, और अंत में उसे फिर से शुरू करता है, इसलिए उसे चलता रहने दें। कुछ भी बदलने से पहले यह डेटाबेस को जैसा है वैसा `Backups/before-restore-<date>T<time>Z-v<version>.backup` में सहेजता है (`npm run restore -- --no-safety-backup` यह छोड़ देता है)। यह बैकअप को एक नए डेटाबेस में रीस्टोर करता है, उसे इंस्टॉल किए गए OneUptime संस्करण तक लाता है, और उसके बाद ही उसे OneUptime के डेटाबेस की जगह रखता है, जिसे यह `oneuptimedb_old_<time>` के रूप में रखता है। अगर कोई चरण विफल होता है, तो यह बताता है कि कौन-सा, और OneUptime का डेटाबेस जैसा था वैसा ही रहता है। जब आप रीस्टोर किए गए डेटा से संतुष्ट हों, तो रीस्टोर के अंत में छपे कमांड से पुराना डेटाबेस हटा दें।

बैकअप OneUptime के उसी संस्करण पर रीस्टोर होता है जिसने उसे बनाया, या किसी नए संस्करण पर। किसी पुराने संस्करण पर उसके बनाए बैकअप के साथ लौटने के लिए `ONEUPTIME_ROLLBACK_RESTORE=<backup> npm run rollback` चलाएँ: यह उस संस्करण को चेक आउट करता है और उसे शुरू करने से पहले बैकअप को डेटाबेस की जगह रखता है, जैसा [Docker Compose पर वापस जाना](/docs/installation/upgrading#docker-compose-पर-वापस-जाना) बताता है। `npm run rollback` 14.0.94 तक वापस जाता है: उससे पुराने संस्करण के लिए उसका टैग चेक आउट करें और `APP_TAG` को उस पर सेट करें, जैसा वह खंड कहता है, फिर उस संस्करण का बनाया बैकअप रीस्टोर करें। अपने PostgreSQL (`DATABASE_RESTORE_HOST`) के साथ, उसके उपयोगकर्ता को डेटाबेस बनाने का अधिकार चाहिए (`ALTER USER <user> CREATEDB;`), और उसे OneUptime के डेटाबेस का स्वामी या superuser होना चाहिए।

> [!CAUTION]
> `restore.sh` पूरे डेटाबेस को बैकअप से बदल देता है: बैकअप बनने के बाद जो कुछ बदला, वह OneUptime से चला जाता है। यह शुरू करने से पहले पूछता है; जो बैकअप और डेटाबेस नाम यह दिखाए, उन्हें जाँच लें।

## सिर्फ़ वही चलाएँ जिसकी आपको ज़रूरत है

कई सर्वर OneUptime को एक ही काम के लिए चलाते हैं, जैसे वेबसाइटों पर नज़र रखना और स्थिति पृष्ठ प्रकाशित करना। मास्टर एडमिन उन उत्पादों को, जिन्हें कोई इस्तेमाल नहीं करता, सर्वर के सभी प्रोजेक्ट के लिए एक साथ बंद कर सकता है, Admin Dashboard में **सेटिंग्स > उत्पाद** के तहत।

- **प्रीसेट** एक क्लिक में हर स्विच सेट करते हैं: **मॉनिटरिंग और स्थिति पृष्ठ** मॉनिटर, घटनाएं, ऑन-कॉल, स्थिति पृष्ठ और अनुसूचित रखरखाव रखता है; **घटना प्रतिक्रिया** अलर्ट, SLOs, वर्कफ़्लो और रनबुक जोड़ता है; **सब कुछ** हर उत्पाद रखता है। **उत्पाद एक-एक करके चुनें** किसी एक उत्पाद को चालू या बंद करता है। उपयोगकर्ता, टीमें और प्रोजेक्ट सेटिंग्स हमेशा चालू रहते हैं।
- बंद उत्पाद हर प्रोजेक्ट के **उत्पाद** मेनू से, मुख्य पृष्ठ से और खोज से हट जाता है, और **प्रोजेक्ट सेटिंग्स > उत्पाद** उसे बंद दिखाता है। उसके किसी पेज का लिंक बताता है कि यह उत्पाद इस सर्वर पर बंद है और उसे कौन चालू कर सकता है।
- API, वर्कफ़्लो और Slack, Microsoft Teams, Mattermost व Matrix ऐप उत्पाद के रिकॉर्ड बनाने, बदलने या हटाने से इनकार करते हैं, और AI से पूछें उसे छोड़ देता है। पढ़ना अब भी काम करता है, क्योंकि चालू रहने वाले उत्पाद दूसरों के रिकॉर्ड दिखाते हैं: कोई घटना अपने मॉनिटरों के नाम बताती है।
- OneUptime AI उत्पाद पर कोई काम शुरू नहीं करता: न कोई जाँच, न पोस्टमॉर्टम का मसौदा, न कोई सुधार, न कोड सुधार और न कोई इनसाइट। जब तक रनबुक बंद है, कोई रनबुक अब भी अपने शेड्यूल, वेबहुक और नियमों से चलती है, और कुछ और उसे शुरू नहीं करता: न कोई व्यक्ति, न स्वचालित सुधार, न OneUptime AI, न कोई सुरक्षा प्लेबुक और न कोई वर्कफ़्लो।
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

छह सेवाएँ अब भी चलती हैं: `ingress`, `app`, `probe-1`, `browser-runner`, `postgres` और `clickhouse`। ClickHouse बना रहता है, क्योंकि मॉनिटर अपने नतीजे और लॉग उसी में रखते हैं। Kubernetes पर, अपनी Helm values में `products.onThisServer: monitoring-and-status-pages`, `telemetry.disableIngestion: true` और `globalRunner.enabled: false` सेट करें।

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

जिस सर्वर पर Docker के पास 16 GB से कम मेमोरी है, वहाँ `npm start` ClickHouse, Valkey और `probe-1` को उनकी अपनी मेमोरी सीमा देता है और उसे `config.env` में लिखता है। OneUptime की अपनी सेवाएँ अब Node.js नहीं चलातीं और उनकी कोई सीमा सेट करने को नहीं है: `npm start` इसके बजाय हर सेवा के लिए मेमोरी का एक हिस्सा अलग रखता है, उतना जितना उसके Node.js हीप के पास था। तब किसी व्यस्त पल में एक सेवा पूरे सर्वर की मेमोरी खत्म करने के बजाय अपनी ही सीमा में काम करती है। PostgreSQL के साझा बफ़र और अलग रखे गए हिस्सों के साथ, ये सीमाएँ मिलकर मेमोरी का लगभग चार-पाँचवाँ हिस्सा होती हैं, और `npm start` बताता है कि उसने क्या सेट किया।

| सेटिंग | यह किसे सीमित करती है | मेमोरी में हिस्सा | कम से कम |
| --- | --- | --- | --- |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse, बाइट में | 1/3 | 1024 MB |
| `VALKEY_MAX_MEMORY` | Valkey | 1/16 | 256 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | `probe-1` और `browser-runner`, हर एक अलग से: खुद प्रोब और उसके सिंथेटिक रन के ब्राउज़र | — | 2048 MB |

`GLOBAL_PROBE_1_MEMORY_LIMIT` हर उस सर्वर पर 2048 MB होती है जहाँ इसे सेट किया जाता है: `browser-runner` में 1.5 GiB तक के एक सिंथेटिक रन के लिए जगह, इसलिए `probe-1` अपने सिंथेटिक रन एक-एक करके चलाता है, और शुरू होते समय `browser-runner` का लॉग यही बताता है। यह उस चार-पाँचवें हिस्से में शामिल नहीं है, क्योंकि किसी रन का ब्राउज़र, आमतौर पर 600 से 900 MiB, अपनी मेमोरी केवल तब तक लेता है जब तक रन चलता है। जब तक `config.env` में `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY` या `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES` सेट है, `npm start` `probe-1` को कोई सीमा नहीं देता, और हर शुरुआत पर यह बताता है: रिलीज़ 18.3.0 या उससे पहले की `config.env` इन्हें `4` और `1610612736` पर सेट करती है, यानी एक साथ चार रन, हर एक 1.5 GiB तक, जो 2048 MB में नहीं समा सकते। सीमा सेट करवाने के लिए दोनों को ख़ाली कर दें।

`npm start` ख़ाली या गायब सेटिंग भरता है, और आपकी सेट की हुई वैल्यू रखता है: जिस सेटिंग को आप ख़ाली करते हैं, उसका आकार अगली शुरुआत में फिर से तय होता है। 16 GB या उससे ज़्यादा पर यह कोई सेटिंग सेट नहीं करता, और हर सेवा अपना डिफ़ॉल्ट रखती है। कम-RAM ओवरले के साथ भी यह कोई सेटिंग सेट नहीं करता, जो हर कंटेनर को ख़ुद सीमित करता है। इन सेटिंग्स से पहले के इंस्टॉल की `config.env` में `VALKEY_MAX_MEMORY=2gb` होता है, जिसे `npm start` रखता है: जब यह कहे कि सीमाएँ मिलकर मेमोरी का बहुत ज़्यादा हिस्सा हो जाती हैं, तो वह सेटिंग ख़ाली करें।

`npm start` यह भी `config.env` में `ONEUPTIME_MEMORY_SIZED_FOR` के रूप में लिखता है कि उसने सीमाएँ कितनी मेमोरी के लिए तय कीं। जब Docker की मेमोरी 5% से ज़्यादा बदलती है, जैसे सर्वर का आकार बदलने पर, तो यह हर उस सीमा का आकार फिर से तय करता है जिसमें अब भी उसका लिखा मान है। 16 GB या उससे अधिक पर, और स्केल ओवरले के बिना, यह उन्हें ख़ाली कर देता है, ताकि हर सेवा फिर से अपना डिफ़ॉल्ट ले। यह अपनी बदली हर सीमा छापता है। जो सीमा आपने बदली, वह वैसी ही रहती है जैसी आपने सेट की; जब वह उससे आधी से कम हो जो `npm start` उसे देता, तो `npm start` हर शुरुआत पर यह बताता है।

ClickHouse ऐसी क्वेरी को मना कर देता है जो उसे उसकी सीमा से आगे ले जाए, और भरा हुआ Valkey लिखने से मना कर देता है, जिन्हें टेलीमेट्री भेजने वाले फिर से आज़माते हैं। 19.0.0 से पहले की `config.env` में अब भी वे Node.js हीप हो सकते हैं जो `npm start` ने लिखे थे, जैसे `APP_NODE_MAX_HEAP_MB`: `npm start` हर उस हीप को खाली कर देता है जिसमें अब भी उसका लिखा मान है, क्योंकि अब उन्हें कुछ नहीं पढ़ता, और सर्वर उस मान का नाम लेता है जो आपने खुद सेट किया हो।

स्केल ओवरले के साथ, `npm start` हर सर्वर पर सीमाएँ तय करता है, 16 GB या उससे अधिक वाले पर भी, और ओवरले की `worker`, `critical-worker` और `telemetry-writer` सेवाओं की हर रेप्लिका के लिए एक हिस्सा अलग रखता है। उसका Valkey `VALKEY_MAX_MEMORY` के बजाय `SCALE_VALKEY_MAX_MEMORY` लेता है, जो ख़ाली होने पर 4 GB है, और PostgreSQL 1 GB साझा बफ़र। ओवरले उस Valkey को तभी शुरू करता है जब `COMPOSE_PROFILES` में कोई प्रोफ़ाइल हो, चाहे कोई भी: सिर्फ़ ओवरले के साथ, `npm start` कोई Valkey नहीं गिनता और वे 4 GB ClickHouse के लिए छोड़ देता है। इसलिए सेवाओं के हिस्से छोटे होते हैं, और ClickHouse मेमोरी के 85% में से बचा हुआ हिस्सा लेता है। किसी सेवा के लिए 8096 MB से ज़्यादा अलग नहीं रखा जाता।

| सेटिंग | यह किसे सीमित करती है | मेमोरी में हिस्सा | कम से कम |
| --- | --- | --- | --- |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse, बाइट में | 85% में से बाकी | 1024 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | `probe-1` और `browser-runner`, हर एक अलग से: खुद प्रोब और उसके सिंथेटिक रन के ब्राउज़र | 1/8 | 2048 MB |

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
| `worker` | वे वर्कर जो `app` की जगह बैकग्राउंड जॉब चलाते हैं (`WORKER_REPLICAS`, डिफ़ॉल्ट `2`)। | `DISABLE_QUEUE_WORKERS=true` सेट करें ताकि `app` केवल API/UI/इंजेशन सँभाले। |
| `critical-worker` | वर्कर जो ऑन-कॉल पेजिंग और एस्केलेशन, प्रोब के नतीजे, टेलीमेट्री मॉनिटर के मूल्यांकन और नई घटनाओं के फ़ॉलो-अप अकेले सँभालते हैं, ताकि टेलीमेट्री की बाढ़ उन्हें धीमा न कर सके (`CRITICAL_WORKER_REPLICAS`, डिफ़ॉल्ट `2`)। | `WORKER_QUEUES=-critical` सेट करें, ताकि `app` और `worker` वे क्यू उनके लिए छोड़ दें। |
| `telemetry-writer` | निश्चित आकार की ClickHouse फैन-इन राइटर लेयर (`TELEMETRY_WRITER_REPLICAS`, डिफ़ॉल्ट `2`)। | `TELEMETRY_WRITER_URL=http://telemetry-writer:3002` सेट करें। |
| `pgbouncer` | आंतरिक पोर्ट `6432` पर PgBouncer ट्रांज़ैक्शन कनेक्शन पूलर। | `DATABASE_HOST=pgbouncer` और `DATABASE_PORT=6432` सेट करें। |

जब तक `config.env` किसी ऐसी लेयर को काम सौंपती है जो नहीं चलेगी, `npm start` कुछ भी शुरू करने से पहले रुक जाता है, और बताता है कि क्या जोड़ना है: बिना `worker` सेवा के `DISABLE_QUEUE_WORKERS=true` से क्यू को कोई नहीं सँभालता, यानी न कोई सूचना जाती और न कोई शेड्यूल किया गया जॉब चलता, और बिना `critical-worker` सेवा के `WORKER_QUEUES=-critical` से पेजिंग को कोई नहीं सँभालता। जब कोई लेयर किसी दूसरे सर्वर पर चलती है, जैसे ऐसे वर्कर जो अपने जॉब इस सर्वर के PostgreSQL से लेते हैं, तो उसका नाम `config.env` में दें, जैसे `ONEUPTIME_TIERS_ON_OTHER_HOSTS=worker`।

`worker` कंटेनर केवल क्यू वर्कर शुरू करते हैं (`APP_ROLE=worker`), और `telemetry-writer` कंटेनर केवल टेलीमेट्री एंडपॉइंट (`APP_ROLE=telemetry-writer`): इनमें से कोई भी API, UI या दस्तावेज़ नहीं परोसता, और न ही gRPC पर OTLP या MQTT के लिए सुनता है। किसी एक से API, UI और दस्तावेज़ भी शुरू करवाने के लिए `config.env` में `WORKER_APP_ROLE=all` या `TELEMETRY_WRITER_APP_ROLE=all` सेट करें। `critical-worker` कंटेनर केवल क्रिटिकल क्यू के वर्कर शुरू करते हैं (`APP_ROLE=critical-worker`, `WORKER_QUEUES=critical`), `config.env` का `WORKER_QUEUES` बाकियों को चाहे जो दे।

ओवरले के साथ, `npm start` मेमोरी सीमाएँ सर्वर के हिसाब से तय करता है, और हर `worker`, `critical-worker` और `telemetry-writer` के लिए मेमोरी का एक हिस्सा अलग रखता है, जैसा ऊपर मेमोरी सीमाओं वाला हिस्सा बताता है।

आप `POSTGRES_SHARED_BUFFERS`, `POSTGRES_EFFECTIVE_CACHE_SIZE`, `POSTGRES_MAX_CONNECTIONS`, `POSTGRES_WORK_MEM`, `POSTGRES_MAINTENANCE_WORK_MEM`, `POSTGRES_AUTOVACUUM_WORK_MEM`, `POSTGRES_AUTOVACUUM_MAX_WORKERS`, `CLICKHOUSE_MAX_CONCURRENT_QUERIES`, `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO`, `CLICKHOUSE_MARK_CACHE_SIZE`, `CLICKHOUSE_INDEX_MARK_CACHE_SIZE` और Valkey की मेमोरी के ज़रिये सीधे `config.env` में भी डेटास्टोर सीमाएँ ट्यून कर सकते हैं: इस ओवरले में वह `VALKEY_MAX_MEMORY` नहीं, बल्कि `SCALE_VALKEY_MAX_MEMORY` है (ख़ाली होने पर `4gb`)।

`pgbouncer` प्रोफ़ाइल के साथ, PostgreSQL सिर्फ़ वे कनेक्शन देखता है जो PgBouncer का पूल खोलता है: ज़्यादा से ज़्यादा `PGBOUNCER_DEFAULT_POOL_SIZE` (डिफ़ॉल्ट रूप से 200), जिसकी सीमा `PGBOUNCER_MAX_DB_CONNECTIONS` तय करता है। जब वे सब इस्तेमाल में होते हैं, तो स्टेटमेंट PgBouncer में इंतज़ार करते हैं और `PGBOUNCER_QUERY_WAIT_TIMEOUT` (30 सेकंड) के बाद मना कर दिए जाते हैं। **स्वास्थ्य > क्षमता** PgBouncer का पूल पढ़ता है: जैसे ही कोई स्टेटमेंट उसमें एक सेकंड इंतज़ार कर ले, या एक सेकंड के अंतर पर की गई दो रीडिंग में स्टेटमेंट इंतज़ार करते मिलें, **PostgreSQL कनेक्शन** अपनी सीमा के पास होता है और मास्टर एडमिन को एक ईमेल मिलता है। जो पूल भरा है पर जिसमें कुछ इंतज़ार नहीं कर रहा, वह ठीक है। `config.env` में `PGBOUNCER_DEFAULT_POOL_SIZE` बढ़ाएँ, `PGBOUNCER_MAX_DB_CONNECTIONS` (डिफ़ॉल्ट रूप से 450) और `POSTGRES_MAX_CONNECTIONS` (डिफ़ॉल्ट रूप से 500) के भीतर, ज़रूरत हो तो उन्हें भी बढ़ाते हुए, और `npm start` चलाएँ। या PostgreSQL को ज़्यादा CPU दें, ताकि हर स्टेटमेंट अपना कनेक्शन कम समय तक रखे। पूल के कनेक्शनों के अलावा, बैकग्राउंड जॉब चलाने वाले हर सर्वर के लिए PostgreSQL पर एक कनेक्शन और होता है, जिस पर उसे नए जॉब की ख़बर मिलती है।

`npm start` और `npm run update` के दौरान ओवरले और उसकी प्रोफ़ाइल चालू रखने के लिए, उन्हें `config.env` में सेट करें: `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml`, और `COMPOSE_PROFILES` आपकी चलाई प्रोफ़ाइल के साथ, जैसे `worker,pgbouncer`। `config.example.env` ओवरले की पढ़ी जाने वाली हर सेटिंग की सूची देती है।

यह जानने के लिए कि किसी सर्वर को ओवरले चाहिए या नहीं, **Admin Dashboard → OneUptime स्वास्थ्य → क्षमता** खोलें। **क्षमता योजना** बताती है कि सर्वर पर किसी चीज़ की कमी है या नहीं: कोई सीमा लगभग पूरी हो गई है, या टेलीमेट्री अस्वीकार हो रही है। ऐसा होने पर वह `config.env` की वे पंक्तियाँ छापती है जो `medium` प्रोफ़ाइल की लेयर चलाती हैं, उन फ़ाइलों और प्रोफ़ाइल के साथ मिलाकर जिनके नाम `config.env` पहले से देती है, फिर `npm start`।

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

`rsync` हर फ़ाइल का स्वामी और अनुमतियाँ बनाए रखता है: अगर सर्वर पर यह नहीं है, तो पहले इसे इंस्टॉल करें। पुराना डेटा रूट, नया नाम पाकर, तब तक रहता है जब तक OneUptime नए से नहीं चलने लगता।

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

## रोज़मर्रा के काम चलाएँ

`./oneuptime`, उस फ़ोल्डर में जिसमें OneUptime इंस्टॉल है, Docker Compose इंस्टॉलेशन के रोज़मर्रा के काम चलाता है। हर काम केवल इसी इंस्टॉलेशन के Compose प्रोजेक्ट पर होता है: कोई भी कमांड सर्वर पर किसी और चीज़ के कंटेनर, इमेज या वॉल्यूम को न रोकती है, न हटाती है।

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

`logs`, `ps`, `stop` और `restart` को केवल Docker चाहिए, इसलिए वे बिना Node.js या npm वाले सर्वर पर भी काम करते हैं। बाकी कमांड वही स्क्रिप्ट चलाती हैं जो `npm start`, `npm run update` और बाकी चलाते हैं, Node.js के साथ और npm के बिना, सिवाय `upgrade` के, जिसे `npm run upgrade` की तरह npm चाहिए। npm स्क्रिप्ट अब भी काम करती हैं। `npm run logs` को सेवा `--` के बाद दें, जैसे `npm run logs -- app`: npm चेतावनी देता है कि `--services=app` काम करना बंद कर देगा। जब `./oneuptime doctor` doctor चलाता है, तो उसके समाधान `./oneuptime` कमांड के नाम लेते हैं।

### पता, HTTPS या प्रोडक्ट बदलें

इंस्टॉलर वह पता पूछता है जिस पर लोग OneUptime खोलते हैं, वे HTTPS पर कैसे कनेक्ट होते हैं और यह कौन-से प्रोडक्ट चलाता है, पर केवल नए सर्वर पर। `./oneuptime configure` आपके मौजूदा इंस्टॉलेशन पर यही सवाल पूछता है। हर सवाल `config.env` की मौजूदा वैल्यू दिखाता है, जिसे आप Enter दबाकर रखते हैं। यह केवल वही सेटिंग्स बदलता है जो आपने बदलीं, फिर उनके साथ OneUptime शुरू करता है। Docker Compose केवल उन्हीं कंटेनर को फिर से बनाता है जिनकी सेटिंग्स बदलीं।

```bash
./oneuptime configure
```

बिना पूछे जवाब देने के लिए, जैसे किसी स्क्रिप्ट में:

```bash
./oneuptime configure --host oneuptime.example.com --https letsencrypt --email ops@example.com --products everything
```

`--https` `http`, `letsencrypt` या `proxy` (आपकी अपनी रिवर्स प्रॉक्सी) लेता है। `--products` `everything`, `monitoring-and-status-pages` या `incident-response` लेता है। OneUptime शुरू किए बिना `config.env` बदलने के लिए `--no-restart` जोड़ें।

किसी एक सेटिंग को पढ़ने या बदलने, और फिर उसके साथ OneUptime शुरू करने के लिए:

```bash
./oneuptime config get HOST
./oneuptime config set SERVER_PRODUCTS monitoring-and-status-pages
./oneuptime start
```

`config set` बताता है कि कौन-सी सेवाएँ उस सेटिंग को पढ़ती हैं, जिन्हें `./oneuptime start` उसके साथ फिर से बनाता है। यह ऐसा नाम अस्वीकार करता है जिसे OneUptime का कोई हिस्सा नहीं पढ़ता, और वह सेटिंग बताता है जो शायद आपका मतलब थी।

### सर्वर बूट होने पर OneUptime शुरू करें

```bash
./oneuptime enable-boot
```

इससे systemd सर्वर बूट होने पर Docker शुरू करता है। फिर Docker OneUptime के कंटेनर फिर से शुरू करता है।

## OneUptime अपडेट करें

पहले बैकअप लें, फिर चलाएँ:

```bash
git checkout release
npm run update
```

`npm run update` `config.example.env` की नई सेटिंग्स आपके `config.env` में जोड़ता है (आपके अपने मान बने रहते हैं), नई इमेज लाता है और नई रिलीज़ शुरू करता है। `npm start` की तरह, यह **OneUptime is up!** के साथ ख़त्म होता है।

नई सेटिंग्स `config.env` के अंत में, रिलीज़ का नाम बताने वाली एक पंक्ति के नीचे जाती हैं, हर एक `config.example.env` की उस टिप्पणी के साथ जो उसे समझाती है, और `npm run update` उनके नाम छापता है। जिस सेटिंग को अब कोई रिलीज़ नहीं पढ़ती, वह अपनी जगह रहती है: `npm run update` उसका नाम बताता है, ताकि आप उसकी पंक्ति हटा सकें।

नई रिलीज़ के शुरू होते समय चल रही रिलीज़ सेवा देती रहती है। पहले नई रिलीज़ के डेटाबेस माइग्रेशन अपने अलग कंटेनर में चलते हैं। ज़्यादातर में कुछ सेकंड लगते हैं। कोई माइग्रेशन जो किसी बड़ी टेबल पर इंडेक्स बनाता है, या किसी लॉक का इंतज़ार करता है, कई मिनट ले सकता है। उसे पूरा होने दें: उसे रोकने से माइग्रेशन वापस हो जाता है, और अगला `npm start` उसे फिर से चलाता है। फिर नया ऐप पुराने के साथ-साथ शुरू होता है, और तैयार होते ही काम संभाल लेता है। इस बीच OneUptime लगभग दो सेकंड तक जवाब नहीं देता, जब Docker `ingress` को बदलता है। अगर नया ऐप तैयार नहीं होता, तो पुराना सेवा देता रहता है, और `npm run update` रुककर उसके लॉग की आख़िरी पंक्तियों के साथ कारण बताता है।

Docker पुराने ऐप को रुकने के लिए एक मिनट देता है। ऐप इस समय में चल रहे बैकग्राउंड जॉब पूरे करता है और अपने पास रखा डेटा सहेजता है। जो जॉब उस मिनट के अंत के पास भी चल रहा हो, वह रोक दिया जाता है, और क्यू उसे कुछ मिनट बाद फिर से शुरू करता है।

दूसरे ऐप को लगभग एक मिनट के लिए 512 MB खाली मेमोरी चाहिए। इससे कम होने पर `npm start` यह बताता है, पुराना ऐप पहले रुकता है, और नए के तैयार होने तक OneUptime जवाब नहीं देता। तब माइग्रेशन नए ऐप के शुरू होते समय चलते हैं, और Docker उसे 20 मिनट देता है। अगर उनमें इससे ज़्यादा समय लगे, तो `npm run update` `dependency failed to start` के साथ रुक जाता है, और `npm run doctor` उस माइग्रेशन का नाम बताता है जो अब भी चल रहा है। उसके पूरा होने पर बाकी को शुरू करने के लिए `npm start` चलाएँ।

इमेज लाने से पहले `npm run update` जाँचता है कि जिस डिस्क पर Docker अपनी इमेज रखता है, उस पर नई इमेज के लिए जगह है: लगभग उतनी, जितनी अभी चल रही OneUptime इमेज लेती हैं, और उसके ऊपर डेटाबेस के लिए 2 GB। जगह कम हो, तो यह कुछ भी बदलने से पहले रुक जाता है और बताता है कि कितनी जगह ख़ाली करनी है; `ONEUPTIME_SKIP_DISK_CHECK=true npm run update` फिर भी अपडेट करता है। नई रिलीज़ चल जाने के बाद यह पिछली रिलीज़ की वे इमेज हटा देता है जिन्हें कोई कंटेनर इस्तेमाल नहीं करता, ताकि हर अपडेट के साथ डिस्क भरती न जाए। यह केवल OneUptime की वे इमेज, जिनका अब कोई टैग नहीं रहा, और वे इमेज हटाता है जिन्हें इस इंस्टॉलेशन ने चलाया था, कभी ऐसी इमेज नहीं जिसे कोई कंटेनर इस्तेमाल करता हो, और कभी कोई वॉल्यूम नहीं। टैग वाली इमेज तब तक रहती है जब तक सर्वर पर किसी दूसरे इंस्टॉलेशन को, जैसे रुकी हुई staging कॉपी को, अब भी उसकी ज़रूरत पड़ सकती है: उसका नाम बताया जाता है, उस `docker image rm` के साथ जो किसी को उसकी ज़रूरत न रहने पर उसे हटा देता है। उन्हें रखने के लिए `npm run update -- --keep-old-images` चलाएँ, या `config.env` में `ONEUPTIME_KEEP_OLD_IMAGES=true` सेट करें। `npm run cleanup` जब भी आप उसे चलाएँ, उन्हें हटा देता है।

`npm start` की तरह, `npm run update` कुछ भी बदलने से पहले यह भी जाँचता है कि पुल के लिए क्या चाहिए: जब यह सर्वर किसी प्रॉक्सी से होकर बाहर जाता है पर Docker डेमन की कोई प्रॉक्सी नहीं होती, तो यह चेतावनी देता है, और Docker Compose जिस `IMAGE_REGISTRY` को नहीं मानता, उस पर रुक जाता है। `ONEUPTIME_SKIP_PREFLIGHT=true npm run update` ये जाँचें छोड़ देता है। जब पुल विफल होता है, तो Docker बताता है कि क्यों, और `npm run update` बताता है कि अब स्थिति क्या है: जो रिलीज़ चल रही थी, वह अब भी चल रही है, और इस फ़ोल्डर की फ़ाइलें और `config.env` अब नई रिलीज़ की हैं। जब Docker पुल कर सके, तो `npm run update` फिर से चलाएँ।

कुछ भी बदलने से पहले, `npm run update` पूछता है कि `npm run backup` चलाना है या नहीं। Enterprise Edition के बैकअप सेट होने और शेड्यूल किए गए बैकअप चालू होने पर, जब नई रिलीज़ में चलाने के लिए डेटाबेस माइग्रेशन हों, तो यह इसके बजाय चल रहे ऐप से PostgreSQL का बैकअप लिवाता है, और उस बैकअप का इंतज़ार करता है: उसके विफल होने पर अपडेट उसकी त्रुटि के साथ रुक जाता है और कुछ नहीं बदलता। जब `npm run backup` हर रात शेड्यूल हो और जवाब देने के लिए टर्मिनल पर कोई न हो, जैसे किसी cron जॉब में, तो यह पहले `npm run backup` चलाता है, जब तक नई रिलीज़ में चलाने के लिए कोई माइग्रेशन न हो। `ONEUPTIME_SKIP_BACKUP=true npm run update` कोई बैकअप नहीं लेता, और `SKIP_PRE_UPGRADE_BACKUP=true npm run update` Enterprise Edition का कोई बैकअप नहीं लेता।

`npm run upgrade` यह सब करता है, और इससे ज़्यादा भी: जब `npm run doctor` को ठीक करने लायक कुछ मिलता है, तो यह कुछ भी बदलने से पहले रुक जाता है, और बाद में बताता है कि क्या आया और क्या गया। [एक कमांड से अपग्रेड करें](/docs/installation/upgrading#एक-कमांड-से-अपग्रेड-करें) देखें।

नए मेजर संस्करण पर जाने (उदाहरण के लिए 13 से 14) में ज़्यादा काम लग सकता है: शुरू करने से पहले [OneUptime अपग्रेड करना](/docs/installation/upgrading) पढ़ें।

`config.env` में `APP_TAG=release` हमेशा Community Edition की नवीनतम रिलीज़ लाता है। किसी एक संस्करण पर रहने के लिए `APP_TAG` को उसके नंबर पर सेट करें, जैसे `14.0.22`। Enterprise Edition के लिए टैग `enterprise-release` और `enterprise-14.0.22` हैं।

इसके बजाय स्टेबल चैनल का पालन करने के लिए `APP_TAG=stable` (Enterprise Edition के लिए `enterprise-stable`) सेट करें और `npm run update` चलाएँ: तब यह फ़ोल्डर `stable` ब्रांच का पालन करता है, जिसमें वह सबसे नई रिलीज़ होती है जो बिना किसी फ़िक्स रिलीज़ के एक हफ़्ते से उपलब्ध है। [रिलीज़ चैनल](/docs/installation/upgrading#रिलीज़-चैनल) में और जानकारी है।

किसी एक रिलीज़ पर जाकर वहीं रहने के लिए `ONEUPTIME_UPDATE_TO=18.3.0 npm run update` चलाएँ: यह उस रिलीज़ की फ़ाइलें चेकआउट करता है और `APP_TAG` को उस पर सेट करता है, ताकि रिलीज़ की इमेज उसकी अपनी फ़ाइलों के साथ चलें। जब अपडेट कोई मेजर संस्करण छोड़ देता, तो `npm run update` कुछ भी बदलने से पहले रुक जाता है, और हर मेजर संस्करण के लिए बारी-बारी से यही कमांड छापता है।

बिना इंटरनेट वाले सर्वर पर, `npm run update` रिलीज़ उस बंडल से लेता है जिसे `air-gap.sh` ने GitHub और Docker Hub तक पहुँचने वाली मशीन पर सहेजा था: `ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.103 npm run update` उसे जाँचता है, उसकी इमेज लोड करता है और फ़ाइलों को उस पर ले जाता है, बिना `docker compose pull` के। जब `npm run update` GitHub तक नहीं पहुँच पाता और उसके पास कोई बंडल नहीं होता, तो वह यह बताता है और कुछ नहीं बदलता। `config.env` में `IMAGE_REGISTRY` हर इमेज Docker Hub के बजाय आपकी अपनी रजिस्ट्री से पुल करता है। [बिना इंटरनेट के Docker Compose](/docs/installation/air-gapped#docker-compose) देखें।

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

नई फ़ाइल हर बदला हुआ डिफ़ॉल्ट भी लाती है, हर उस सेटिंग के लिए जिसे आपकी `.env` छोड़ देती है, उन चेतावनियों के बिना जो `npm run update` पहले देता है: [सेटिंग्स जिनका डिफ़ॉल्ट बदला](/docs/installation/upgrading#सेटिंग्स-जिनका-डिफ़ॉल्ट-बदला) उन्हें सूचीबद्ध करता है। अगर आपकी `.env` त्वरित शुरुआत को TLS पर आपके अपने PostgreSQL की ओर इंगित करती है, तो 18.4.0 के बाद की रिलीज़ से OneUptime डेटाबेस का प्रमाणपत्र जाँचता है (`DATABASE_SSL_REJECT_UNAUTHORIZED` `true` है), और जब प्रमाणपत्र जाँच में पास नहीं होता, तो कनेक्ट नहीं होता। अपडेट करने से पहले, उस पर हस्ताक्षर करने वाले CA को `.env` में `DATABASE_SSL_CA` में रखें, जब तक कि किसी सार्वजनिक CA ने हस्ताक्षर न किए हों, या पहले की तरह उसे जाँचे बिना कनेक्ट करने के लिए वहाँ `DATABASE_SSL_REJECT_UNAUTHORIZED=false` सेट करें।

नई रिलीज़ के डेटाबेस माइग्रेशन ऐप के शुरू होते समय चलते हैं: `up -d` उनके लिए 20 मिनट तक इंतज़ार करता है, और ऐप के तैयार होते ही `ingress`, `probe-1` और `global-runner` शुरू करता है। अगर यह `dependency failed to start` के साथ रुक जाए, जबकि `docker compose -f compose.quickstart.yml logs app` अब भी `Still applying` कहता हो, तो माइग्रेशन पूरा होने दें, फिर `docker compose -f compose.quickstart.yml up -d` फिर से चलाएँ।

18.7 तक त्वरित शुरुआत एक Valkey चलाती थी, जिसमें क्यू में लगे जॉब और वर्कफ़्लो की वे स्वीकृतियाँ रहती थीं जिनका किसी ने अभी जवाब नहीं दिया था। नई रिलीज़ को उसकी ज़रूरत नहीं है। वहाँ से अपडेट करने पर, पुराने Valkey में जो कुछ अब भी है उसे नई रिलीज़ अपने आप ले लेती है, और `up -d` इसके लिए उस कंटेनर को चलता छोड़ देता है। एक घंटे बाद कंटेनर हटा दें:

```bash
docker compose -f compose.quickstart.yml rm --stop --force valkey
```

फिर भी त्वरित शुरुआत के साथ Valkey चलाने के लिए, `.env` में `COMPOSE_PROFILES=ha` और `VALKEY_HOST=valkey` सेट करें, या ClamAV भी चलाते हों तो `COMPOSE_PROFILES=clamav,ha`। यह डिस्क पर कुछ नहीं रखता, इसलिए इसके रीस्टार्ट होने पर रेट लिमिट के काउंटर नए सिरे से शुरू होते हैं। उन्हें इसके `valkey` वॉल्यूम में बनाए रखने के लिए वहाँ `VALKEY_APPEND_ONLY=yes` भी सेट करें। साथ आने वाला ClamAV तभी शुरू होता है जब `.env` में `COMPOSE_PROFILES=clamav` हो, और वहाँ `CLAMAV_HOST=clamav` भी होने पर OneUptime अपलोड की गई फ़ाइलें उससे स्कैन करता है।

नई फ़ाइल अपने पास वाले `certs` फ़ोल्डर को ingress में भी माउंट करती है, और `TRUSTED_CA_CERTIFICATES_FILE` जिस फ़ाइल का नाम देती है उसे app, ingress, प्रोब, ग्लोबल Runner और doctor में, जैसे पूर्ण इंस्टॉल करता है: आपका अपना सर्टिफ़िकेट और आपका अपना प्रमाणपत्र प्राधिकरण `.env` से काम करते हैं। `certs` फ़ोल्डर न हो, तो Docker उसे ख़ाली बना देता है। अगर आपकी `.env` पहले से `TRUSTED_CA_CERTIFICATES_FILE` सेट करती है, जो पहले किसी कंटेनर तक नहीं पहुँचती थी, तो अपडेट से पहले वह फ़ाइल उसकी जगह पर रखें: जब तक वह नहीं है, `up -d` Docker के संदेश `bind source path does not exist` के साथ किसी भी कंटेनर को बदलने से पहले रुक जाता है।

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

यह बताता है कि क्या गड़बड़ है, सबसे गंभीर पहले, हर पंक्ति के साथ सटीक सुधार, और आख़िर में **Everything looks right.** या ठीक करने लायक बातों की गिनती लिखता है। यह हर कंटेनर जाँचता है और जो नहीं चल रहा उसके लॉग की आख़िरी पंक्तियाँ दिखाता है, साथ ही `config.env`, क्या `HOST` इस सर्वर तक पहुँचता है और क्या उसके आगे लगा प्रॉक्सी होस्ट नाम और `X-Forwarded-Proto` आगे भेजता है, `PROVISION_SSL` चालू होने पर प्रमाणपत्र, और ख़ाली डिस्क जगह भी जाँचता है। यह OneUptime से भी पूछता है कि वह अपने बारे में क्या देखता है: PostgreSQL, ClickHouse और Valkey, माइग्रेशन, क्यू, वह टेलीमेट्री जो उसने स्वीकार की और फिर खो दी, और पिछले दिन में वे समय जब वह कुछ प्राप्त नहीं कर रहा था, वह टेलीमेट्री जिसे वह अभी मना कर रहा है क्योंकि डिस्क पर उसका बफ़र या Valkey की मेमोरी लगभग भर गई है, क्या PostgreSQL, ClickHouse और Valkey की घड़ियाँ उसकी अपनी घड़ी से मेल खाती हैं, संस्करण, और सर्वर के सेटअप चरण, जैसे ईमेल और प्रोब। OneUptime की कोई जाँच जो चल नहीं सकी, उसे कभी पास नहीं गिना जाता: जिसका अपना पढ़ना विफल हुआ, जैसे कोई क्वेरी जिसका समय ख़त्म हो गया, वह कारण के साथ ! से चिह्नित होती है, और जब तक कोई जाँच चल नहीं सकी, doctor अंत में बताता है कि सर्वर की कितनी जाँचों को कुछ नहीं मिला और कितनी चल नहीं सकीं, कभी **Everything looks right.** नहीं। इनमें से हर जाँच को कुछ सेकंड मिलते हैं, ताकि OneUptime उन 10 सेकंड के भीतर जवाब दे जितनी देर doctor इंतज़ार करता है: जो डेटाबेस कनेक्शन लेता है पर समय पर जवाब नहीं देता, वह बहुत धीमा होने के कारण ✗ से चिह्नित होता है, और जिस जाँच का समय ख़त्म हो गया, वह न चल पाने वाली जाँच के रूप में ! से चिह्नित होती है। जब OneUptime doctor को बिल्कुल जवाब नहीं देता, जैसे जब कोई डेटाबेस अटक जाता है, तो वह भी ✗ से चिह्नित होता है, ऐप का लॉग दिखाने वाले कमांड के साथ। • से चिह्नित पंक्तियाँ जानने लायक हैं, पर कोई गड़बड़ी नहीं, और गिनी नहीं जातीं: इस सर्वर पर कौन-से उत्पाद बंद हैं और यह कहाँ तय किया गया, और वे जाँचें जो इसलिए नहीं चल सकीं क्योंकि उन्हें चाहिए डेटाबेस जवाब नहीं देता। `SERVER_PRODUCTS` में ऐसा नाम जिसे OneUptime नहीं पहचानता, ! से चिह्नित होता है, ताकि आप उसे देख लें। `npm start` भी इन्हीं जाँचों के साथ ख़त्म होता है और सिर्फ़ वही बताता है जिस पर ध्यान देना है। जब Docker बूट पर शुरू नहीं होता, जिससे रीबूट के बाद OneUptime फिर से चालू नहीं होता, तो doctor चेतावनी भी देता है, और जिस सर्वर पर वह यह नहीं बता सकता, उसे • से चिह्नित करता है।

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

किसी स्क्रिप्ट में, `npm run doctor -- --fix --yes` बिना पूछे सभी सुधार करता है। `--fix` कभी `DATABASE_PASSWORD`, `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, `HOST`, `PROVISION_SSL` या `SERVER_PRODUCTS` नहीं बदलता, कभी कोई वॉल्यूम या कोई डेटा नहीं हटाता, कभी कोई माइग्रेशन न चलाता है, न छोड़ता है, न पलटता है, कभी OneUptime को पुराने संस्करण पर नहीं ले जाता, और कभी कम-RAM प्रोफ़ाइल पर या उससे नहीं बदलता। इनके लिए यह बताता है कि क्या करना है।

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

सब ठीक होने पर यह कुछ नहीं छापता, वरना वह छापता है जिस पर ध्यान देना है, सबसे गंभीर पहले, हर एक उसके समाधान के साथ। `--fix` `--json` या `--quiet` के साथ नहीं चलता, क्योंकि वह हर सुधार से पहले पूछता है, और न ही `--bundle`, जिसका आर्काइव वह रिपोर्ट रखता है जिसे वे नहीं छापते। Kubernetes पर `diagnose.sh --json` और `diagnose.sh --quiet` यही करते हैं, और स्टैंडअलोन त्वरित शुरुआत पर उसका doctor, `-T` के साथ ताकि Docker Compose उसे कोई टर्मिनल न दे: `docker compose -f compose.quickstart.yml run --rm -T doctor --json`।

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

अगर मॉनिटर का प्रोजेक्ट [हर अनुरोध पर सीक्रेट माँगता है](/docs/monitor/incoming-request-monitor#हर-अनुरोध-पर-सीक्रेट-अनिवार्य-करें), या कोई दूसरी सेवा bearer टोकन माँगती है, तो वह सीक्रेट भी सेट करें:

```bash title="config.env"
SELF_HEARTBEAT_SECRET=YOUR_SECRET
```

फिर हर अनुरोध उसे `Authorization: Bearer` के रूप में साथ ले जाता है, और किसी दूसरे पते को वह नहीं भेजा जाता। सीक्रेट के बिना, या ग़लत सीक्रेट के साथ, ऐसा प्रोजेक्ट `401` जवाब देता है, और **OneUptime स्वास्थ्य** यह बताता है।

### उसका पता जाँचें

`https://<HOST>/status/health` तब तक `200` देता है जब तक **OneUptime स्वास्थ्य** पर कुछ ठीक करने को न हो, और `503` तब, जब कुछ ठीक करना हो, या जब OneUptime बता न सके। इसे साइन-इन की ज़रूरत नहीं, इसलिए यह `ok`, `degraded` या `unknown` से ज़्यादा कुछ नहीं बताता। इस पर एक HTTP मॉनिटर लगाएँ। एक बार में एक हिस्से पर नज़र रखने के लिए:

| पता | `200` देता है जब तक |
| --- | --- |
| `/status/health` | **OneUptime स्वास्थ्य** पर कुछ ठीक करने को नहीं है। |
| `/status/ready` | ऐप तैयार है, और PostgreSQL तक पहुँचता है। |
| `/status/database` | PostgreSQL जवाब देता है। |
| `/status/global-cache` | Valkey जवाब देता है, या OneUptime उसके बिना चलता है। |
| `/status/analytics-database` | ClickHouse जवाब देता है। |

कोई पता सिर्फ़ तब तक जवाब देता है जब तक सर्वर देता है: जब पूरा सर्वर बंद हो, तो सिर्फ़ हार्टबीट की चुप्पी यह बताती है। दोनों इस्तेमाल करें।

OneUptime के बैकग्राउंड जॉब हर 5 मिनट में जाँचते हैं कि वह अपने बारे में क्या देखता है, और जो पाते हैं उसे 90 दिन तक रखते हैं। **OneUptime स्वास्थ्य** आख़िरी जाँच दिखाता है, साथ में यह कि हर समस्या कब से है और पिछले 24 घंटों में क्या ठीक हुआ, और उसका इतिहास पेज पिछले 30 दिन दिखाता है: हर समस्या कब शुरू हुई, कब ठीक हुई, और हर दिन की उन जाँचों का हिस्सा जिन्हें ठीक करने को कुछ नहीं मिला। इतिहास यह भी दिखाता है कि सर्वर पर क्या बदला: हर `app` या `worker` प्रोसेस जो शुरू हुई, उसके चलाए संस्करण के साथ, हर संस्करण बदलाव, हर माइग्रेशन रन, और सर्वर सेटिंग्स का हर सेव, सेटिंग्स के नामों और उन्हें सेव करने वाले के साथ, कभी उनके मान नहीं। जो समस्या किसी संस्करण बदलाव, सेटिंग बदलाव या माइग्रेशन रन के 2 घंटे के भीतर शुरू हुई, वह उसके साथ दिखाई जाती है। अगर आख़िरी जाँच 15 मिनट से ज़्यादा पुरानी है, तो दोनों पेज यह बताते हैं: जाँचें कि `app` सेवा, या स्केल ओवरले की `worker` सेवा, चल रही है। पेज का फिर से जाँचें बटन, `npm run doctor` और `diagnose.sh` हमेशा तुरंत जाँच करते हैं।

शुरू होते समय ऐप दोबारा शुरू होने के बजाय PostgreSQL का तब तक इंतज़ार करता है जब तक वह जवाब न दे। ClickHouse और, जहाँ वह उसे इस्तेमाल करता है, Valkey के पास जवाब देने के लिए कुछ सेकंड होते हैं। फिर वह उनके बिना शुरू हो जाता है: मॉनिटर, घटनाएँ और ऑन-कॉल पेजिंग चलते रहते हैं, और `/status/ready` और **OneUptime स्वास्थ्य** बताते हैं कि कौन-सा उपलब्ध नहीं है। हर बार दोबारा कोशिश करते समय वह अपने लॉग में बताता है कि वह किसका इंतज़ार कर रहा है, क्यों, और क्या जाँचना है। doctor भी यही कारण दिखाता है:

```text
Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 20 s.
```

पंक्ति में बताई गई चीज़ ठीक करें, फिर `npm start` चलाएँ। अगर आप चाहते हैं कि ऐप इसके बजाय कुछ समय बाद रुक जाए, तो `config.env` में `DATASTORE_BOOT_WAIT_TIMEOUT_MS` को मिलीसेकंड में उतने समय पर सेट करें।

जिस त्रुटि को ऐप का कोड नहीं सँभालता (एक panic), वह उस अनुरोध या जॉब को ख़त्म कर देती है जिसमें वह हुई, और ऐप चलता रहता है: अनुरोध को जवाब में त्रुटि मिलती है, और जॉब को किसी भी असफल जॉब की तरह दोबारा आज़माया जाता है। सिर्फ़ जब वह ऐसे हिस्से को ख़त्म कर दे जिसके बिना ऐप नहीं चल सकता, जैसे वह हिस्सा जो क्यू के जॉब उठाता है, तब ऐप 10 सेकंड तक जितना हो सके उतना पूरा करता है और कोड 1 के साथ बंद हो जाता है, और Docker उसे फिर से शुरू करता है। उसके लॉग में `panicked at` वाली एक पंक्ति होती है जो बताती है कि त्रुटि कोड में कहाँ हुई। `npm run doctor -- --logs` उसे दिखाता है।

## समस्या निवारण

`npm run doctor` से शुरू करें: यह नीचे की ज़्यादातर समस्याएँ उनके सुधार के साथ बताता है।

जब आप मदद माँगें, किसी GitHub issue में या [oneuptime.com/support](https://oneuptime.com/support) पर, तो वह एक आर्काइव संलग्न करें जिसे `npm run doctor -- --bundle` `oneuptime` फ़ोल्डर में लिखता है, `oneuptime-support-<host>-<UTC time>.tar.gz`। इसमें doctor का कहा हुआ, `docker compose ps`, `docker inspect` से हर कंटेनर की स्थिति, हर सेवा के लॉग की आखिरी 1,000 पंक्तियाँ, हर सीक्रेट की वैल्यू को `[redacted]` से बदलकर `config.env`, और OneUptime, Docker और इमेज के संस्करण होते हैं; जब OneUptime जवाब देता है, तो उसका अपना सपोर्ट बंडल और जाँचें भी। यह OneUptime के बंद होने पर भी लिखा जाता है, केवल आप इसे पढ़ सकते हैं, और यह कहीं नहीं भेजा जाता: आप इसे ख़ुद संलग्न करते हैं। लॉग में फिर भी आपके उपयोगकर्ताओं के नाम और वे किसकी निगरानी करते हैं, यह आ सकता है, इसलिए साझा करने से पहले इसे पढ़ लें।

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
Admin Dashboard में **OneUptime स्वास्थ्य > डायग्नोस्टिक लॉग** खोलें और किसी एक सेवा का लॉग लेवल बढ़ाएँ: ऐप, वर्कर (उसके साथ क्रिटिकल वर्कर), टेलीमेट्री राइटर, ग्लोबल प्रोब या ग्लोबल Runner। एक लेवल चुनें और कितनी देर के लिए: 15 मिनट, 1 घंटा या 4 घंटे। कुछ भी फिर से शुरू नहीं होता, इसलिए आप जिसे डीबग कर रहे हैं, वह वैसा ही रहता है। ऐप, वर्कर और टेलीमेट्री राइटर 10 सेकंड के भीतर उस लेवल पर लॉग करने लगते हैं; साथ आने वाले प्रोब और ग्लोबल Runner अपने अगले चेक-इन से, एक मिनट के भीतर। समय पूरा होने पर, या जब आप **अभी LOG_LEVEL पर लौटाएँ** चुनते हैं, हर एक अपने-आप `LOG_LEVEL` पर लौट जाता है। **स्वास्थ्य लॉग** दर्ज करता है कि किसने कौन-सा लेवल बढ़ाया, और वह कब वापस गया। DEBUG पंक्तियों में संवेदनशील डेटा हो सकता है, इसलिए लेवल सिर्फ़ उतनी देर बढ़ाएँ जितनी ज़रूरत हो।

किसी एक सेवा को उसके अपने लेवल पर रखने के लिए, `config.env` में उसका वेरिएबल सेट करें और `npm start` चलाएँ: `APP_LOG_LEVEL`, `GLOBAL_PROBE_1_LOG_LEVEL`, `GLOBAL_PROBE_2_LOG_LEVEL` या `GLOBAL_RUNNER_LOG_LEVEL`, और `docker-compose.scale.yml` के साथ `WORKER_LOG_LEVEL`, `CRITICAL_WORKER_LOG_LEVEL` और `TELEMETRY_WRITER_LOG_LEVEL`। ख़ाली होने पर हर एक `LOG_LEVEL` का पालन करता है।
:::

:::details किसी त्रुटि संदेश में संदर्भ दिया गया है
संदर्भ, जैसे `1a2b3c4d`, विफल हुए अनुरोध की id की शुरुआत है, और उस अनुरोध के लिए OneUptime का जवाब अपने `X-Request-Id` हेडर में पूरी id बताता है। ingress और ऐप दोनों अनुरोध की अपनी पंक्तियों पर id लिखते हैं: ingress अपनी एक्सेस पंक्ति के अंत में, `req=` और id के रूप में, और ऐप जवाब देते समय लिखी अपनी हर पंक्ति के समय और लेवल के बाद, `[ref 1a2b3c4d]` के रूप में। विफल हुए अनुरोध के लिए ऐप एक और पंक्ति लिखता है, जो बताती है कि वह कौन-सा अनुरोध था और क्या गलत हुआ, इसलिए दोनों लॉग में संदर्भ खोजने पर दिखता है कि क्या विफल हुआ और क्यों:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app ingress | grep -i 1a2b3c4d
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
