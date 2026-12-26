# आपदा रिकवरी

किसी डिस्क, वॉल्यूम या पूरे सर्वर के साथ आप क्या खोते हैं, बैकअप लेने का हर तरीका कितना डेटा खो सकता है, रीस्टोर में कितना समय लगता है, और ज़रूरत पड़ने से पहले कैसे जाँचें कि आपके बैकअप रीस्टोर होते हैं। कमांड OneUptime 18.4, उसकी स्क्रिप्ट और उसके Helm चार्ट के हैं।

:::cards
- [हर वॉल्यूम में क्या होता है](#हर-वॉल्यूम-में-क्या-होता-है): उसे खोने की कीमत, रिकवर कैसे करें, और क्या OneUptime आपको बताता है।
- [बैकअप कितना खो सकता है](#बैकअप-कितना-खो-सकता-है): बैकअप लेने के हर तरीके का रिकवरी पॉइंट और अनुमानित रिकवरी समय।
- [रीस्टोर का अभ्यास करें](#रीस्टोर-का-अभ्यास-करें): बैकअप को ऐसी जगह रीस्टोर करें जहाँ वह कुछ भी न बदले, उसे जाँचें, और उसका समय मापें।
- [इन्हें सर्वर से बाहर रखें](#इन्हें-सर्वर-से-बाहर-रखें): बैकअप, कुंजियाँ और लाइसेंस।
- [VALKEY_APPEND_ONLY कब चालू करें](#valkey_append_only-कब-चालू-करें): बहुत कम, और सिर्फ़ वहाँ जहाँ Valkey चलता है। उसके रीस्टार्ट से क्यू का कोई काम नहीं खोता।
:::

## हर वॉल्यूम में क्या होता है

OneUptime अपना डेटा दो डेटा स्टोर में रखता है। PostgreSQL में वह सब होता है जो आपने सेट अप किया है: बिना बैकअप के इसे खो दें, तो आप शून्य से फिर शुरू करते हैं। ClickHouse में टेलीमेट्री होती है, जिसके बिना भी OneUptime चल सकता है। जहाँ Valkey भी चलता है, जैसे Kubernetes पर, वहाँ उसमें कैश, काउंटर और लॉक होते हैं, जिन्हें OneUptime फिर से बना लेता है।

### Docker Compose पर वॉल्यूम

Docker Compose हर डेटा स्टोर को प्रोजेक्ट के नाम वाले Docker वॉल्यूम में रखता है: `oneuptime_` और वॉल्यूम का नाम, जब तक आपने `COMPOSE_PROJECT_NAME` नहीं बदला। `docker volume ls` उन्हें सूचीबद्ध करता है।

| वॉल्यूम | इसमें क्या होता है | इसे खोने की कीमत | रिकवर कैसे करें | क्या OneUptime आपको बताता है? |
| --- | --- | --- | --- | --- |
| `oneuptime_postgres` | वह सब जो आपने सेट अप किया है: प्रोजेक्ट, मॉनिटर, घटनाएँ, ऑन-कॉल नीतियाँ, स्थिति पृष्ठ, उपयोगकर्ता, अपलोड की गई फ़ाइलें, और सर्वर की अपनी सेटिंग्स। | सब कुछ। OneUptime एक नए सर्वर की तरह फिर से शुरू होता है, बिना किसी खाते के। | `npm run restore` से आख़िरी बैकअप रीस्टोर करें ([बैकअप और रीस्टोर](/docs/installation/docker-compose#बैकअप-और-रीस्टोर) देखें), या Enterprise Edition का बैकअप ([बैकअप रीस्टोर करें](/docs/installation/backups#बैकअप-रीस्टोर-करें) देखें)। | नहीं: यह अपना साइन-अप पेज दिखाता है, जैसा नया सर्वर दिखाता है। जब तक PostgreSQL जवाब नहीं देता, **OneUptime स्वास्थ्य** **PostgreSQL** (`postgres`) सूचीबद्ध करता है। |
| `oneuptime_postgres-17` | PostgreSQL 17 का डेटा, जब `npm run upgrade-postgres` वह सब वहाँ ले जा चुका हो जो `oneuptime_postgres` में था: तब `config.env` में `POSTGRES_VOLUME=postgres-17` होता है। | सब कुछ, जैसे डेटा ले जाए जाने से पहले `oneuptime_postgres` को खोने पर होता। जब तक आप `oneuptime_postgres` नहीं हटाते, उसमें उससे पहले का डेटा रहता है, बाद में लिखे गए डेटा के बिना। | `npm run restore` से आख़िरी बैकअप रीस्टोर करें, जैसे `oneuptime_postgres` के लिए। | नहीं, जैसे `oneuptime_postgres` के लिए। |
| `oneuptime_clickhouse` | लॉग, मेट्रिक्स, ट्रेस, एक्सेप्शन और मॉनिटर लॉग, और टेबल के बारे में ClickHouse Keeper के रिकॉर्ड, जिनकी ClickHouse को उनमें लिखने के लिए ज़रूरत होती है। | टेलीमेट्री का इतिहास। OneUptime शुरू होने पर खाली टेबल बनाता है, और तब से नई टेलीमेट्री रखता है। | ClickHouse का बैकअप रीस्टोर करें ([नए सर्वर पर ClickHouse रीस्टोर करें](/docs/installation/move#नए-सर्वर-पर-clickhouse-रीस्टोर-करें) देखें), या खाली टेबल के साथ शुरू करें। | नहीं। जब तक ClickHouse जवाब नहीं देता: **ClickHouse** (`clickhouse`)। जब उसकी डिस्क भर जाती है: **ClickHouse डिस्क** (`clickhouse-disk`)। |
| `oneuptime_valkey` | कुछ नहीं, जब तक `COMPOSE_PROFILES` में `ha` के साथ Valkey न चले और `VALKEY_APPEND_ONLY=yes` न हो: तब OneUptime का कैश। | ज़्यादा से ज़्यादा वर्कफ़्लो की वे स्वीकृतियाँ जिनका किसी ने अभी जवाब नहीं दिया है: चलने का इंतज़ार कर रहे जॉब PostgreSQL में हैं। | रिस्टोर करने को कुछ नहीं। OneUptime अपना कैश फिर से भर लेता है। | नहीं। जब तक Valkey जवाब नहीं देता: **Valkey** (`valkey`)। जब वह वॉल्यूम में नहीं लिख पाता: **Valkey पर्सिस्टेंस** (`valkey-persistence-failed`)। |
| `oneuptime_clamav` | ClamAV के मैलवेयर सिग्नेचर, जब `COMPOSE_PROFILES=clamav` उसे चलाता है। | सिग्नेचर का नया डाउनलोड। ClamAV के जवाब देने तक अपलोड अस्वीकार होते हैं। | रीस्टोर करने को कुछ नहीं: ClamAV शुरू होने पर उन्हें डाउनलोड करता है। | नहीं। |
| `oneuptime_sip-voice-gateway-voices` | SIP वॉइस गेटवे के लिए इसमें रखी गई Piper आवाज़ें, जब `COMPOSE_PROFILES=sip-voice-gateway` उसे चलाता है। | वे आवाज़ें। जब तक उन्हें फिर से इसमें नहीं रखा जाता, गेटवे अपने कॉल eSpeak-NG से बोलता है, जो उसकी इमेज में है। | Piper की `.onnx` फ़ाइलें और उनकी `.onnx.json` फ़ाइलें फिर से इसमें रखें ([एयर-गैप्ड SMS और कॉल](/docs/self-hosted/air-gapped-sms-and-calls) देखें)। | नहीं। |
| `oneuptime_telemetry-wal` | The logs, metrics and traces the app accepted and has not yet written to ClickHouse, each app container's in a folder of its own. It is empty but for the time ClickHouse is away or busy. | That telemetry, though its senders were told it was received. While ClickHouse answers, nothing: the app writes what it accepts to ClickHouse within seconds. | Nothing to restore: Docker makes the volume again at the next `npm start`. A container that starts writes to ClickHouse what the containers that stopped left in it. | No. While ClickHouse does not answer: **ClickHouse** (`clickhouse`). |
| `oneuptime_browser-runner-key` | वह कुंजी जिससे `probe-1` और `browser-runner` एक-दूसरे को पहचानते हैं और जो हर बार शुरू होने पर नई बनती है। | कुछ नहीं। | रीस्टोर करने को कुछ नहीं। | नहीं। |

Valkey के बिना, `app` वह सब अपनी ही मेमोरी में रखता है जो Valkey रखता। रुकते समय वह इसे PostgreSQL में लिख देता है, इसलिए OneUptime को रीस्टार्ट या अपडेट करने पर कुछ नहीं खोता। अगर उसे अचानक मार दिया जाए या उसका सर्वर फेल हो जाए, तब भी जिन्हें वह पेज करने वाला था उन सबको पेज किया जाता है: सिर्फ़ कुछ गिनतियों के आख़िरी सेकंड खोते हैं, और जो उस पल साइन इन कर रहा था वह फिर से शुरू करता है। बाद में OneUptime को Valkey देने पर, उसका अगला स्टार्ट रखी हुई चीज़ें वहाँ ले जाता है।

`oneuptime` फ़ोल्डर की दो चीज़ें भी उतनी ही अहम हैं:

- **`config.env`** में `ENCRYPTION_SECRET` और दूसरी कुंजियाँ होती हैं, जब तक OneUptime कोई कुंजी किसी फ़ाइल से न पढ़े, जैसे वह फ़ाइल जिसका नाम `ENCRYPTION_SECRET_FILE` बताता है: वह फ़ाइल भी उतनी ही अहम है। OneUptime किसी दूसरे `ENCRYPTION_SECRET` से एन्क्रिप्ट किए गए डेटाबेस पर शुरू नहीं होता, और उसका लॉग और `npm run doctor` बताते हैं कि क्यों। जो डेटाबेस OneUptime के अपनी कुंजी जाँचने से पहले का है, उस पर वह शुरू हो जाता है, उसके सहेजे क्रेडेंशियल खाली पढ़े जाते हैं, पासवर्ड से साइन-इन विफल होते हैं, और **OneUptime स्वास्थ्य** **एन्क्रिप्शन सीक्रेट** (`encryption-secret-mismatch`) सूचीबद्ध करता है। [सीक्रेट](/docs/self-hosted/secrets) देखें।
- **`Backups`** में वे बैकअप होते हैं जो `npm run backup` बनाता है। विफल होने वाली डिस्क उन्हें भी साथ ले जाती है, जब तक उन्हें सर्वर से बाहर कॉपी न किया गया हो।

### Kubernetes पर वॉल्यूम

चार्ट हर डेटा स्टोर को एक PersistentVolumeClaim पर रखता है, जहाँ `<release>` आपकी रिलीज़ का नाम है। `kubectl get pvc -n <namespace>` उन्हें सूचीबद्ध करता है।

| वॉल्यूम | इसमें क्या होता है | इसे खोने की कीमत | रिकवर कैसे करें | क्या OneUptime आपको बताता है? |
| --- | --- | --- | --- | --- |
| `data-<release>-postgresql-0` | बिल्ट-इन PostgreSQL: वह सब जो आपने सेट अप किया है, जैसे Docker Compose पर। | सब कुछ। OneUptime एक नए सर्वर की तरह फिर से शुरू होता है, बिना किसी खाते के। | आख़िरी बैकअप रीस्टोर करें: आपके क्लाउड का वॉल्यूम स्नैपशॉट, एक डंप ([Restore the built-in PostgreSQL from a dump](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-built-in-postgresql-from-a-dump) देखें), या Enterprise Edition का बैकअप ([बैकअप रीस्टोर करें](/docs/installation/backups#बैकअप-रीस्टोर-करें) देखें)। | नहीं, जैसे Docker Compose पर। जब तक PostgreSQL जवाब नहीं देता: **PostgreSQL** (`postgres`)। |
| `data-<release>-clickhouse-shard0-0` | बिल्ट-इन ClickHouse: टेलीमेट्री, और टेबल के बारे में उसके Keeper के रिकॉर्ड। | टेलीमेट्री का इतिहास। | ClickHouse का बैकअप रीस्टोर करें: Enterprise Edition का, या ClickHouse का अपना ([Kubernetes पर ClickHouse रीस्टोर करें](/docs/installation/move#kubernetes-पर-clickhouse-रीस्टोर-करें) देखें)। या खाली टेबल के साथ शुरू करें, जिन्हें माइग्रेट Job अगले `helm upgrade` पर बनाता है। | नहीं। जब तक ClickHouse जवाब नहीं देता: **ClickHouse** (`clickhouse`)। जब उसकी डिस्क भर जाती है: **ClickHouse डिस्क** (`clickhouse-disk`)। |
| `data-<release>-valkey-0` | केवल `valkey.master.persistence.enabled` के साथ: OneUptime का कैश। | ज़्यादा से ज़्यादा वर्कफ़्लो की वे स्वीकृतियाँ जिनका किसी ने अभी जवाब नहीं दिया है: चलने का इंतज़ार कर रहे जॉब PostgreSQL में हैं। | रीस्टोर करने को कुछ नहीं। | नहीं। जब तक यह जवाब नहीं देता: **Valkey** (`valkey`)। |
| `<release>-postgresql-cnpg-1`, `-2`, `-3` | CloudNativePG के साथ: हर इंस्टेंस के लिए PostgreSQL की एक कॉपी। | एक: कुछ नहीं, क्योंकि बाकी में वही डेटा है। प्राइमरी का वॉल्यूम खोने पर वे आख़िरी लिखे गए बदलाव खो सकते हैं जो स्टैंडबाय तक अभी नहीं पहुँचे थे। सभी: सब कुछ। | एक: CloudNativePG बाकी से इंस्टेंस फिर से बनाता है। सभी: वॉल्यूम स्नैपशॉट रीस्टोर करें ([Restore the CloudNativePG cluster from a volume snapshot](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-cloudnativepg-cluster-from-a-volume-snapshot) देखें)। | नहीं। जब तक PostgreSQL जवाब नहीं देता: **PostgreSQL** (`postgres`)। |
| `data-volume-template-chi-…`, हर ClickHouse रेप्लिका के लिए एक | Altinity ऑपरेटर के साथ: हर रेप्लिका के लिए टेलीमेट्री की एक कॉपी। | एक: कुछ नहीं, जब तक दूसरी रेप्लिका में वही डेटा है। सभी: टेलीमेट्री का इतिहास। | एक: जब रेप्लिका नए वॉल्यूम पर चलने लगे, तो **OneUptime स्वास्थ्य > ClickHouse** पर जाँचें कि वह बराबरी पर आ गई है। सभी: जैसे बिल्ट-इन ClickHouse के लिए। | **OneUptime स्वास्थ्य > ClickHouse** पीछे रह गई या गायब रेप्लिका को सूचीबद्ध करता है (Enterprise Edition)। |
| `data-<release>-clickhouse-keeper-0`, `-1`, `-2` | Altinity ऑपरेटर के साथ: ClickHouse Keeper, जो रेप्लिकेटेड टेबल के रिकॉर्ड रखता है। | एक: कुछ नहीं, क्योंकि बाकी दो अब भी सहमत हैं। एक से ज़्यादा: ClickHouse की टेबल केवल-पढ़ने वाली हो सकती हैं, और नई टेलीमेट्री सहेजी नहीं जाती। | एक: नया बाकी दो से बराबरी पर आ जाता है। एक से ज़्यादा: Keeper चलने के बाद, हर केवल-पढ़ने वाली टेबल पर [`SYSTEM RESTORE REPLICA`](https://clickhouse.com/docs/sql-reference/statements/system#restore-replica) चलाएँ। | **OneUptime स्वास्थ्य > ClickHouse** केवल-पढ़ने वाली रेप्लिका और Keeper कनेक्शन दिखाता है (Enterprise Edition)। |

कुंजियाँ किसी वॉल्यूम पर नहीं होतीं: चार्ट उन्हें `<release>-secrets` Secret में रखता है, जब तक आप उन्हें अपनी वैल्यू में सेट न करें। `helm uninstall` उस Secret और वॉल्यूम को वहीं छोड़ देता है, और नेमस्पेस हटाने से दोनों हट जाते हैं। कुंजियों की एक कॉपी क्लस्टर के बाहर रखें: [अपनी कुंजियाँ सँभालकर रखें](/docs/installation/kubernetes#अपनी-कुंजियाँ-सँभालकर-रखें) देखें।

The telemetry the app's and the ingest's pods accepted and have not yet written to ClickHouse is on no volume either: a Deployment's pods keep no disk. As a pod stops while ClickHouse is away, it hands those rows to another pod of its Deployment, which keeps them in its own log and writes them to ClickHouse once it can. A pod that stops with no other running, or that is stopped before it is done, loses them.

## बैकअप कितना खो सकता है

रीस्टोर उस पल को वापस लाता है जब उसका बैकअप लिया गया था, और उसके बाद लिखा गया सब खो देता है: दो बैकअप के बीच का समय वह है जितना आप खो सकते हैं, यानी आपका रिकवरी पॉइंट। रीस्टोर में कितना समय लगता है, यानी आपका रिकवरी समय, यह डेटा के आकार और आपकी डिस्क पर निर्भर करता है।

| आप बैकअप कैसे लेते हैं | रिकवरी पॉइंट: रीस्टोर क्या खो सकता है | रिकवरी समय, अनुमानित |
| --- | --- | --- |
| `npm run backup`, हर रात (Docker Compose) | एक दिन तक: यह इस सर्वर के समय से 03:00 बजे चलता है (`BACKUP_AT`)। केवल PostgreSQL, जब तक आप ClickHouse का भी बैकअप न लें। सर्वर खो जाने पर, केवल वे बैकअप बचते हैं जो उससे बाहर कॉपी किए गए थे। | वापस कॉपी करना, PostgreSQL का रीस्टोर (नीचे), और OneUptime को रोकने और फिर से शुरू करने के कुछ मिनट। |
| Enterprise Edition के बैकअप | दो बैकअप के बीच के समय तक, एक घंटे से एक हफ़्ते तक (**कितनी बार**), और बैकअप में लगने वाला समय। | आपके स्टोरेज से बैकअप का डाउनलोड, PostgreSQL का रीस्टोर (नीचे), और ClickHouse का रीस्टोर, जो उसका बैकअप वापस कॉपी करता है। |
| CloudNativePG के वॉल्यूम स्नैपशॉट (Kubernetes) | दो स्नैपशॉट के बीच के समय तक: [अपने डेटा का बैकअप लें](/docs/installation/kubernetes#अपने-डेटा-का-बैकअप-लें) के शेड्यूल के साथ एक दिन। केवल PostgreSQL। | आम तौर पर कुछ मिनट, आकार चाहे जो हो: नए क्लस्टर का वॉल्यूम स्नैपशॉट से बनता है। |
| आपके क्लाउड के वॉल्यूम स्नैपशॉट | दो स्नैपशॉट के बीच के समय तक। | आम तौर पर कुछ मिनट, आकार चाहे जो हो: हर वॉल्यूम अपने स्नैपशॉट से बनता है। |
| चार्ट के बिल्ट-इन PostgreSQL का हाथ से लिया गया डंप | पिछली बार डंप लेने के बाद का सब कुछ। | वापस कॉपी करना, PostgreSQL का रीस्टोर (नीचे), और OneUptime को रोकने और फिर से शुरू करने का समय। |

अंदाज़े के लिए, एक जॉब में `pg_restore` के साथ, जैसे `npm run restore` उसे चलाता है, SSD स्टोरेज और PostgreSQL 15 वाले एक व्यस्त क्लाउड सर्वर पर: OneUptime की 1,200 टेबल और उनके 4,900 इंडेक्स, बिना पंक्तियों के, डेढ़ मिनट में रीस्टोर हुए, और तीन इंडेक्स वाली 2.5 GB की टेबल, यानी 370 MB का डंप, एक मिनट में। इसलिए कुछ मिनट गिनें, और डेटाबेस के हर GB के लिए लगभग आधा मिनट और। बहुत सारे इंडेक्स वाली टेबल, और धीमी डिस्क, ज़्यादा समय लेती हैं। कुछ क्लाउड पर, स्नैपशॉट से बना वॉल्यूम शुरू में धीरे पढ़ता है, जब तक उसका डेटा स्नैपशॉट से लाया नहीं जाता। आपके अपने आँकड़े अभ्यास से मिलते हैं: [रीस्टोर का अभ्यास करें](#रीस्टोर-का-अभ्यास-करें) देखें।

### कोई पॉइंट-इन-टाइम रिकवरी नहीं

OneUptime के किसी भी संस्करण में पॉइंट-इन-टाइम रिकवरी नहीं है। ऊपर का हर तरीका वह पल वापस लाता है जब उसका बैकअप या स्नैपशॉट लिया गया था, दो पलों के बीच का कोई पल कभी नहीं। PostgreSQL को किसी भी पल पर रीस्टोर करने के लिए, उसका write-ahead log लिखे जाते ही आर्काइव होना चाहिए, जिसे OneUptime सेट अप नहीं करता:

- **आपका अपना PostgreSQL**, जिसका write-ahead log [pgBackRest](https://pgbackrest.org) या [WAL-G](https://github.com/wal-g/wal-g) उसके सर्वर के बाहर के स्टोरेज में आर्काइव करता है।
- **मैनेज्ड PostgreSQL**, जैसे Amazon RDS, Google Cloud SQL या Azure Database for PostgreSQL, जो उतने दिनों की पॉइंट-इन-टाइम रिकवरी रखता है जितने आप चुनें। [मैनेज्ड PostgreSQL पर](/docs/installation/move#मैनेज्ड-postgresql-पर) देखें।
- **[Barman Cloud प्लगइन](https://cloudnative-pg.io/plugin-barman-cloud/) के साथ CloudNativePG**, जो write-ahead log को ऑब्जेक्ट स्टोरेज में आर्काइव करता है। चार्ट इसे सेट अप नहीं करता।

ClickHouse में भी पॉइंट-इन-टाइम रिकवरी नहीं है: ClickHouse का बैकअप वही पल है जब वह लिया गया था।

### PostgreSQL और ClickHouse का बैकअप अलग-अलग पलों पर होता है

`npm run backup` और Enterprise Edition पहले PostgreSQL का बैकअप लेते हैं, फिर ClickHouse का। PostgreSQL का बैकअप वह पल है जब उसका डंप शुरू हुआ। ClickHouse का बैकअप डंप पूरा होने के बाद शुरू होता है, और उसमें हर टेबल वैसी होती है जैसी ClickHouse ने उसे पढ़ते समय पाई। इसलिए ClickHouse में थोड़ा ज़्यादा होता है: उन मिनटों की टेलीमेट्री और मॉनिटर लॉग जो डंप में लगे: ऊपर की 2.5 GB की टेबल के लिए आधा मिनट। दो वॉल्यूम के स्नैपशॉट में उतना ही अंतर होता है जितना उन पलों में जब वे लिए गए, जब तक आपका स्टोरेज उन्हें एक साथ न ले। Docker Compose आम तौर पर दोनों वॉल्यूम एक डिस्क पर रखता है, और उस डिस्क का स्नैपशॉट दोनों को एक ही पल पर लेता है।

एक साथ रीस्टोर करने पर, दोनों फिर भी साथ काम करते हैं: उन मिनटों की टेलीमेट्री में ऐसे मॉनिटर, घटनाएँ या सेवाएँ हो सकती हैं जो रीस्टोर किए गए PostgreSQL में नहीं हैं। केवल PostgreSQL रीस्टोर करें, तो ClickHouse में बैकअप के बाद लिखी गई टेलीमेट्री रहती है, ऐसे मॉनिटर और सेवाओं के लिए जो शायद अब मौजूद न हों।

## रीस्टोर का अभ्यास करें

जब तक कोई बैकअप रीस्टोर नहीं किया गया, आप नहीं जानते कि वह रीस्टोर हो सकता है। उसे ऐसी जगह रीस्टोर करें जहाँ वह कुछ भी न बदले, जाँचें कि उसमें क्या है, और उसका समय मापें: वही समय आपके रिकवरी समय का ज़्यादातर हिस्सा है। ऐसा तब करें जब आपके बैकअप चलने लगें, हर बड़े अपग्रेड के बाद, और हर कुछ महीनों में।

### Docker Compose पर अभ्यास करें

`npm run restore` दूसरे नाम के डेटाबेस में रीस्टोर करता है, जबकि OneUptime अपने डेटाबेस पर चलता रहता है। इसे `--with-clickhouse` के बिना चलाएँ, जो ClickHouse की टेबल बदल देता। अभ्यासों के बीच, `npm run backup -- --verify`, या `config.env` में `BACKUP_VERIFY=weekly`, डंप को एक अस्थायी PostgreSQL में रीस्टोर करता है और बताता है कि वह रीस्टोर होता है या नहीं: [जाँचें कि बैकअप रीस्टोर होता है](/docs/installation/docker-compose#जाँचें-कि-बैकअप-रीस्टोर-होता-है) देखें।

:::steps
#### रीस्टोर को एक अस्थायी डेटाबेस की ओर करें

`config.env` में, `DATABASE_RESTORE_NAME` को ऐसे डेटाबेस पर सेट करें जो मौजूद नहीं है:

```bash title="config.env"
DATABASE_RESTORE_NAME=oneuptimedb_rehearsal
```

#### सबसे नया बैकअप उसमें रीस्टोर करें

```bash
time npm run restore
```

पुष्टि माँगने से पहले, जाँचें कि वह लक्ष्य डेटाबेस के रूप में `oneuptimedb_rehearsal` बताता है। यह जाँचता है कि `config.env` का `ENCRYPTION_SECRET` वही कुंजी है जिससे बैकअप बनाया गया था (`ENCRYPTION_SECRET_FILE` सेट होने पर यह जाँच नहीं सकता, और यह बताता है), बैकअप को `oneuptimedb_rehearsal` में रीस्टोर करता है, और OneUptime को चलता रहने देता है। सर्वर से बाहर गई कॉपी का अभ्यास करने के लिए, पहले उसे `Backups` फ़ोल्डर में रखें, और उसका नाम दें: `npm run restore -- db-<date>T<time>Z-v<version>.backup`।

#### जाँचें कि अस्थायी डेटाबेस में क्या है

```bash
echo 'SELECT (SELECT count(*) FROM "User") AS users, (SELECT count(*) FROM "Project") AS projects, (SELECT count(*) FROM "Monitor") AS monitors' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d oneuptimedb_rehearsal'
```

गिनतियाँ उस दिन की हैं जिस दिन बैकअप बनाया गया था।

#### अस्थायी डेटाबेस हटाएँ

```bash
echo 'DROP DATABASE "oneuptimedb_rehearsal"' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d postgres'
```

फिर `config.env` में `DATABASE_RESTORE_NAME` को वापस `oneuptimedb` पर सेट करें, या अगर आपने `DATABASE_NAME` बदला था तो उस पर।
:::

साल में एक बार, पूरे सर्वर के खो जाने का अभ्यास करें: किसी दूसरे सर्वर पर, केवल उसके साथ जो आप सर्वर से बाहर रखते हैं, [Docker Compose से Docker Compose](/docs/installation/move#docker-compose-से-docker-compose) का पालन करें।

### Enterprise Edition के बैकअप का अभ्यास करें

स्टेजिंग इंस्टॉलेशन पर अभ्यास करें, प्रोडक्शन पर कभी नहीं: रीस्टोर उस इंस्टॉलेशन का डेटा बदल देता है जिस पर वह चलता है। स्टेजिंग बैकअप को अपने अलग स्टोरेज से रीस्टोर करता है, इसलिए वह अपनी बैकअप सेटिंग्स रखता है और आपके प्रोडक्शन स्टोरेज में कभी बैकअप नहीं लेता। अभ्यासों के बीच, साप्ताहिक [रीस्टोर ड्रिल](/docs/installation/backups#रीस्टोर-ड्रिल) सबसे नया बैकअप लाइव डेटाबेस के बगल में अस्थायी डेटाबेस में रीस्टोर करती है, और सर्वर सेटअप दिखाता है कि पिछली बार कोई ड्रिल कब सफल हुई।

:::steps
#### बैकअप को अलग स्टोरेज में कॉपी करें

प्रोडक्शन पर कोई बैकअप चुनें, जैसे **सेटिंग्स → बैकअप** में सबसे नया, और उसका फ़ोल्डर, `oneuptime/backups/<backup>/`, उसमें मौजूद हर चीज़ के साथ, अपने गंतव्य से ऐसे बकेट या कंटेनर में उसी पाथ पर कॉपी करें जो किसी और काम में इस्तेमाल न होता हो। तब स्टेजिंग इंस्टॉलेशन वहीं पढ़ता और लिखता है, आपके प्रोडक्शन बैकअप में कभी नहीं।

#### स्टेजिंग OneUptime इंस्टॉल करें

Enterprise Edition को किसी दूसरे सर्वर या क्लस्टर पर, उस संस्करण पर जिसने बैकअप बनाया या किसी नए संस्करण पर, प्रोडक्शन के `ENCRYPTION_SECRET` के साथ इंस्टॉल करें ([OneUptime को स्थानांतरित करें](/docs/installation/move) देखें)। रीस्टोर को लाइसेंस की ज़रूरत नहीं होती, इसलिए ट्रायल वाला नया इंस्टॉलेशन भी रीस्टोर करता है।

#### स्टेजिंग पर बैकअप रीस्टोर करें

स्टेजिंग पर **सेटिंग्स → बैकअप** में, उसके अलग बकेट को गंतव्य के रूप में सेट अप करें। बैकअप वहाँ सूचीबद्ध होता है: उसे वैसे रीस्टोर करें जैसा [बैकअप रीस्टोर करें](/docs/installation/backups#बैकअप-रीस्टोर-करें) बताता है, और नोट करें कि इसमें कितना समय लगता है।

#### स्टेजिंग जाँचें, फिर उसे हटाएँ

प्रोडक्शन के किसी खाते से साइन इन करें, अपने मॉनिटर ढूँढें, और **OneUptime स्वास्थ्य** खोलें: उसमें **एन्क्रिप्शन सीक्रेट** का कोई निष्कर्ष नहीं होता। रीस्टोर ने स्टेजिंग की अपनी बैकअप सेटिंग्स रखीं, इसलिए स्टेजिंग ने आपके प्रोडक्शन स्टोरेज में कभी बैकअप नहीं लिया। उसे अनइंस्टॉल करें, और उसका बकेट हटाएँ।
:::

### Kubernetes पर अभ्यास करें

- **बिल्ट-इन PostgreSQL:** OneUptime के डेटाबेस के बगल में, जो चलता रहता है, एक नए डेटाबेस में डंप रीस्टोर करें: [Restore the built-in PostgreSQL from a dump](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-built-in-postgresql-from-a-dump) के चरण 2 और 3 चलाएँ, पंक्तियाँ जाँचें, फिर नया डेटाबेस हटाएँ।
- **CloudNativePG:** OneUptime के क्लस्टर के बगल में, एक अलग क्लस्टर में वॉल्यूम स्नैपशॉट रीस्टोर करें: [Restore the CloudNativePG cluster from a volume snapshot](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-cloudnativepg-cluster-from-a-volume-snapshot) के चरण 1 और 2 चलाएँ, उसके डेटा की तुलना OneUptime के डेटा से करें, फिर उस क्लस्टर को हटाएँ: `kubectl delete cluster <release>-postgresql-check -n <namespace>`।

## इन्हें सर्वर से बाहर रखें

सर्वर की अपनी डिस्क पर रखी कॉपी उस डिस्क के साथ खो जाती है। इन्हें कहीं और रखें, जैसे किसी दूसरे क्षेत्र या किसी दूसरे क्लाउड खाते में:

- **बैकअप।** Docker Compose पर, `BACKUP_OFFSITE_DESTINATION` हर बैकअप को सर्वर से बाहर कॉपी करता है: [बैकअप को सर्वर से बाहर कॉपी करें](/docs/installation/docker-compose#बैकअप-को-सर्वर-से-बाहर-कॉपी-करें) देखें। Enterprise Edition अपने बैकअप आपके चुने स्टोरेज में लिखता है: ऐसा स्टोरेज चुनें जो उसी सर्वर या क्लस्टर पर न हो। जहाँ आपका क्लाउड अनुमति देता है, वहाँ अपने क्लाउड के स्नैपशॉट किसी दूसरे क्षेत्र या खाते में रखें।
- **कुंजियाँ।** Docker Compose पर, `config.env`: `BACKUP_OFFSITE_INCLUDE_CONFIG=true` उसे हर बैकअप के बगल में कॉपी करता है, ऐसे पासफ़्रेज़ से एन्क्रिप्ट करके जिसे आप कहीं और रखते हैं, जैसे पासवर्ड मैनेजर में। OneUptime जो कुंजी किसी फ़ाइल से पढ़ता है ([फ़ाइलों से सीक्रेट पढ़ें](/docs/self-hosted/hardening#फ़ाइलों-से-सीक्रेट-पढ़ें) देखें), वह उस कॉपी में नहीं होती: वह फ़ाइल भी रखें। Kubernetes पर, आपकी वैल्यू और `<release>-secrets` Secret: [वैल्यू और कुंजियाँ कॉपी करें](/docs/installation/move#वैल्यू-और-कुंजियाँ-कॉपी-करें) देखें। `ENCRYPTION_SECRET` के बिना, OneUptime रीस्टोर किए गए डेटाबेस पर शुरू नहीं होता।
- **बैकअप गंतव्य।** Enterprise Edition पर, बकेट, उसका क्षेत्र या एंडपॉइंट, और ऐसी कुंजी जो उसे पढ़ सके। OneUptime इन्हें उसी डेटाबेस में रखता है जिसे बैकअप रीस्टोर करते हैं, इसलिए बैकअप ढूँढने के लिए नए इंस्टॉलेशन को ये कहीं और से चाहिए।
- **लाइसेंस।** अपनी लाइसेंस कुंजी रखें: रीस्टोर किया गया डेटाबेस अपना लाइसेंस वापस लाता है, और नए, खाली डेटाबेस को सक्रिय करने के लिए कुंजी चाहिए। ऑफ़लाइन लाइसेंस टोकन केवल उसी इंस्टॉलेशन पर काम करता है जिसके लिए वह जारी किया गया था। [लाइसेंसिंग](/docs/self-hosted/enterprise#लाइसेंसिंग) देखें।

### Offline Enterprise license continuity during DR

An Enterprise installation's `instanceId` lives in PostgreSQL (`GlobalConfig`), and every signed offline license token is bound to that `instanceId`:

- Cold restore (PostgreSQL backup or snapshot): restoring PostgreSQL onto a replacement server or cluster restores the original `instanceId`. The production offline license token (whether restored in PostgreSQL or mounted via `enterpriseLicense.offlineToken.existingSecret` / `ENTERPRISE_LICENSE_TOKEN_FILE`) stays valid immediately after restore.
- Warm standby (separate empty PostgreSQL database): a standby initialized from scratch generates a different `instanceId`. Give a warm standby its own offline token if it runs before failover, or point it at a replicated/restored copy of production PostgreSQL so it inherits production's `instanceId` on promotion.
- See [Declarative GitOps offline licensing](/docs/self-hosted/enterprise#declarative-gitops-offline-licensing) for Kubernetes Secret rotation and non-production tokens.

## VALKEY_APPEND_ONLY कब चालू करें

बहुत कम, और सिर्फ़ वहाँ जहाँ Valkey चलता है: Kubernetes पर, या `COMPOSE_PROFILES` में `ha` के साथ Docker Compose पर। उसके बिना यह सेटिंग कुछ नहीं करती। Valkey में OneUptime का कैश, और थोड़े समय रहने वाले काउंटर और लॉक रहते हैं। डिफ़ॉल्ट रूप से यह डिस्क पर कुछ नहीं रखता, इसलिए सर्वर के रीबूट, इसकी इमेज के अपडेट या क्रैश से हुआ रीस्टार्ट इसे खाली कर देता है, और OneUptime इसे चलते-चलते फिर से भर देता है। चलने का इंतज़ार कर रहे जॉब PostgreSQL में हैं, इसलिए कोई जॉब नहीं खोता।

रीस्टार्ट के बाद भी वर्कफ़्लो की वे स्वीकृतियाँ जिनका किसी ने अभी जवाब नहीं दिया है, और काउंटर, जैसे रेट लिमिट के काउंटर, बनाए रखने के लिए इसे चालू करें। Docker Compose पर इसे `config.env` में सेट करें, फिर `npm start` चलाएँ:

```bash title="config.env"
VALKEY_APPEND_ONLY=yes
```

तब Valkey अपने वॉल्यूम में एक append-only फ़ाइल लिखता है, ज़्यादा से ज़्यादा एक सेकंड पीछे, जो लगभग `VALKEY_MAX_MEMORY` तक डिस्क की जगह लेती है, और फ़ाइल को फिर से लिखते समय बनाई जाने वाली कॉपी के लिए मेमोरी भी। Kubernetes पर `valkey.master.persistence.enabled: true` यही करता है।

जब Valkey अपनी फ़ाइल नहीं लिख पाता, तो **OneUptime स्वास्थ्य** **Valkey पर्सिस्टेंस** (`valkey-persistence-failed`) सूचीबद्ध करता है।

## अगले कदम

:::cards
- [बैकअप और रीस्टोर](/docs/installation/docker-compose#बैकअप-और-रीस्टोर): Docker Compose पर `npm run backup` और `npm run restore`।
- [बैकअप](/docs/installation/backups): Enterprise Edition के बैकअप, शेड्यूल पर, आपके अपने स्टोरेज में।
- [OneUptime को स्थानांतरित करें](/docs/installation/move): किसी इंस्टॉलेशन को नए सर्वर या क्लस्टर पर रीस्टोर करें।
:::
