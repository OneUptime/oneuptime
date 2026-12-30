# OneUptime स्वास्थ्य

OneUptime हर 5 मिनट में ख़ुद की जाँच करता है: अपने डेटाबेस, अपने बैकग्राउंड जॉब, अपने प्रोब, अपना पता और अपनी सेटिंग्स। जिस पर ध्यान देने की ज़रूरत है, वह Admin Dashboard में **OneUptime स्वास्थ्य** के सबसे ऊपर दिखता है, सबसे गंभीर पहले। सर्वर पर, Docker Compose पर `npm run doctor`, स्टैंडअलोन त्वरित शुरुआत पर `docker compose -f compose.quickstart.yml run --rm doctor`, और Kubernetes पर `helm test` और `diagnose.sh` यही निष्कर्ष प्रिंट करते हैं। हर निष्कर्ष इस पेज पर अपने सेक्शन से लिंक करता है, या उस गाइड से जो उसे पूरा बताती है।

:::cards
- [शुरू करने से पहले](#शुरू-करने-से-पहले): निष्कर्ष कहाँ दिखते हैं, और यह पेज किन कमांड का उपयोग करता है।
- [डेटास्टोर जो जवाब नहीं देते](#डेटास्टोर-जो-जवाब-नहीं-देते): PostgreSQL, ClickHouse और Valkey।
- [PostgreSQL स्वास्थ्य](#postgresql-स्वास्थ्य): कनेक्शन, OneUptime का पूल, लॉक प्रतीक्षाएँ, लंबे ट्रांज़ैक्शन, टेबल ब्लोट, ट्रांज़ैक्शन ID आयु, डिस्क और रेप्लिकेशन स्लॉट, रीड रेप्लिका, पूलर और PostgreSQL का TLS प्रमाणपत्र।
- [Valkey का स्वास्थ्य](#valkey-का-स्वास्थ्य): इसकी निष्कासन नीति, मेमोरी, कनेक्शन और डिस्क पर सहेजना।
- [ClickHouse स्वास्थ्य](#clickhouse-स्वास्थ्य): अस्वीकार किए गए इंसर्ट, म्यूटेशन, पार्ट्स, इसकी डिस्क और इसका स्कीमा।
- [टेलीमेट्री और घड़ियाँ](#टेलीमेट्री-और-घड़ियाँ): अस्वीकार की गई टेलीमेट्री, और घड़ियाँ जो मेल नहीं खातीं।
- [प्रोब](#प्रोब): बैचिंग, पिंग, सिंथेटिक ब्राउज़र और रेप्लिका।
- [पता और प्रमाणपत्र](#पता-और-प्रमाणपत्र): विज़िटर के पते, लाइव अपडेट, OneUptime के आगे की प्रॉक्सी, TLS और आपका अपना प्रमाणपत्र प्राधिकरण।
- [सेटिंग्स, लाइसेंस और संदेश](#सेटिंग्स-लाइसेंस-और-संदेश): एनवायरनमेंट वेरिएबल, स्टार्टअप माइग्रेशन, मास्टर एडमिन का दो-कारक प्रमाणीकरण, Enterprise लाइसेंस, संदेश और कस्टम चैनल, और Slack और Microsoft Teams।
- [होस्ट और क्लस्टर से दिखा](#होस्ट-और-क्लस्टर-से-दिखा): शेड्यूल किए गए doctor को सर्वर पर या क्लस्टर में क्या मिला, और उसकी रिपोर्ट कब रुकती हैं।
- [जो जाँचें नहीं चल सकीं](#जो-जाँचें-नहीं-चल-सकीं): जब OneUptime वह नहीं पढ़ सका जिसकी वह जाँच करता है।
- [अपनी अलग गाइड वाले निष्कर्ष](#अपनी-अलग-गाइड-वाले-निष्कर्ष): माइग्रेशन और अपग्रेड, बैकग्राउंड और शेड्यूल किए गए जॉब, प्रक्रियाएँ और रिलीज़, ClickHouse के अस्वीकार किए गए इंसर्ट और प्रतिधारण, सीक्रेट, हार्टबीट, नेटवर्क, Twilio के कॉलबैक और अपडेट।
:::

## शुरू करने से पहले

Docker Compose के कमांड सर्वर पर, उस फ़ोल्डर में चलते हैं जिसमें OneUptime इंस्टॉल किया गया था। Kubernetes के कमांड रिलीज़ नाम `my-oneuptime` का उपयोग करते हैं, जैसा [Kubernetes और Helm](/docs/installation/kubernetes) में है: इसकी जगह अपना नाम रखें, और जब OneUptime kubectl के मौजूदा नेमस्पेस में नहीं चलता, तो हर कमांड में `-n <namespace>` जोड़ें। ये OneUptime के साथ आने वाले PostgreSQL, ClickHouse और Valkey तक पहुँचते हैं। अगर आप अपने खुद के चलाते हैं, तो वही क्वेरी अपने क्लाइंट से चलाएँ।

:::tabs
@tab Docker Compose
```bash
# What OneUptime says is wrong, with each fix
npm run doctor

# The containers, and the last lines of one's log
npm run ps
npm run logs -- app
```
@tab स्टैंडअलोन त्वरित शुरुआत
```bash
# What OneUptime says is wrong, with each fix
docker compose -f compose.quickstart.yml run --rm doctor

# The containers, and the last lines of one's log
docker compose -f compose.quickstart.yml ps
docker compose -f compose.quickstart.yml logs --tail=200 app
```

इन्हें `compose.quickstart.yml` के बगल में चलाएँ। doctor OneUptime की अपनी इमेज पर चलता है, इसलिए इसे न रिपॉज़िटरी चाहिए, न Node.js: देखें [स्टैंडअलोन त्वरित शुरुआत](/docs/installation/docker-compose#स्टैंडअलोन-त्वरित-शुरुआत-न-क्लोन-न-nodejs)।
@tab Kubernetes
```bash
# What OneUptime says is wrong, with each fix
helm test my-oneuptime --logs

# The pods, and the last lines of one's log
kubectl get pods
kubectl logs deploy/my-oneuptime-app --tail=200
```

`diagnose.sh` भी यही प्रिंट करता है, और पॉड, वॉल्यूम और इनग्रेस की भी जाँच करता है: [समस्या निवारण](/docs/installation/kubernetes#समस्या-निवारण) देखें।
:::

## डेटास्टोर जो जवाब नहीं देते

### PostgreSQL जवाब नहीं देता

PostgreSQL प्रोजेक्ट, मॉनिटर, घटनाएँ, स्थिति पृष्ठ और उपयोगकर्ता रखता है। जब तक यह जवाब नहीं देता, OneUptime कुछ भी पढ़ या सहेज नहीं सकता। आम कारण, सबसे संभावित पहले: इसका कंटेनर या पॉड रुक गया है या बार-बार फिर से शुरू हो रहा है, इसकी डिस्क भरी है, OneUptime जिस पासवर्ड से कनेक्ट होता है वह PostgreSQL का नहीं है, इसकी मेमोरी खत्म हो गई, या हर कनेक्शन लिया जा चुका है।

जब निष्कर्ष कहता है कि PostgreSQL की डिस्क भरी है, तो [PostgreSQL डिस्क](#postgresql-डिस्क) देखें। जब वह कहता है कि PostgreSQL जवाब दे रहा है, फिर भी OneUptime का पूल भरा है, तो PostgreSQL चल रहा है: [PostgreSQL कनेक्शन पूल](#postgresql-कनेक्शन-पूल) देखें।

:::tabs
@tab Docker Compose
देखें कि यह चल रहा है या नहीं, और पढ़ें कि यह क्यों रुका:

```bash
npm run ps
npm run logs -- postgres
df -h
```

डिस्क भरी हो: सर्वर पर जगह खाली करें, फिर `npm start` चलाएँ। लॉग में `password authentication failed` हो: `config.env` में `DATABASE_PASSWORD` को वापस उस पासवर्ड पर सेट करें जिससे PostgreSQL बनाया गया था, फिर `npm start` चलाएँ। नहीं तो इसे फिर से शुरू करने के लिए `npm start` चलाएँ।
@tab Kubernetes
देखें कि यह चल रहा है या नहीं, और पढ़ें कि यह क्यों रुका:

```bash
kubectl get pod my-oneuptime-postgresql-0
kubectl describe pod my-oneuptime-postgresql-0
kubectl logs my-oneuptime-postgresql-0 -c postgresql --previous --tail=200
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
```

`kubectl describe` में `OOMKilled` हो: अपनी Helm values में `postgresql.primary.resources.limits.memory` बढ़ाएँ। डिस्क भरी हो: `postgresql.primary.persistence.size` बढ़ाएँ। फिर `helm upgrade` चलाएँ। अपने खुद के PostgreSQL (`externalPostgres`) के साथ, जाँचें कि वह चल रहा है और यह क्लस्टर उस तक पहुँच सकता है।
:::

### ClickHouse जवाब नहीं देता

ClickHouse लॉग, मेट्रिक्स, ट्रेस और मॉनिटर परिणाम रखता है। जब तक यह जवाब नहीं देता, इनमें से कुछ भी सहेजा नहीं जाता। लॉग, मेट्रिक्स और ट्रेस के मॉनिटर इसका इंतज़ार करते हैं। बाकी सभी मॉनिटर, घटनाएँ और ऑन-कॉल पेजिंग चलते रहते हैं। OneUptime इसके बिना भी शुरू होता है, और इसके जवाब देते ही इसका उपयोग करता है। आम कारण: इसका कंटेनर या पॉड रुक गया है, इसकी डिस्क भरी है, या इसकी मेमोरी खत्म हो गई।

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs -- clickhouse
df -h
```

डिस्क भरी हो: सर्वर पर जगह खाली करें, और OneUptime स्वास्थ्य के **ClickHouse** पेज पर स्वचालित सफ़ाई चालू करें, फिर `npm start` चलाएँ।
@tab Kubernetes
```bash
kubectl get pod my-oneuptime-clickhouse-shard0-0
kubectl describe pod my-oneuptime-clickhouse-shard0-0
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --previous --tail=200
```

`kubectl describe` में `OOMKilled` हो: `clickhouse.resources.limits.memory` बढ़ाएँ। डिस्क भरी हो: `clickhouse.persistence.size` बढ़ाएँ। फिर `helm upgrade` चलाएँ।
:::

### Valkey जवाब नहीं देता

Valkey में OneUptime का कैश, इसकी रेट लिमिट के काउंटर और इसके लॉक रहते हैं, और यह लाइव अपडेट पहुँचाता है। जब तक यह जवाब नहीं देता, लाइव अपडेट रुक जाते हैं, और कोई साइन इन नहीं कर सकता, क्योंकि प्रयास गिने नहीं जा सकते। मॉनिटर, ऑन-कॉल पेजिंग और बाकी बैकग्राउंड जॉब चलते रहते हैं। OneUptime इसके बिना भी शुरू होता है, और इसके जवाब देते ही इसका उपयोग करता है। आम कारण: इसका कंटेनर या पॉड रुक गया है, इसकी मेमोरी खत्म हो गई, या OneUptime जिस पासवर्ड से कनेक्ट होता है वह Valkey का नहीं है।

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs -- valkey
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli PING'
```

जब Valkey काम करता है, तो आख़िरी कमांड `PONG` जवाब देता है। इसे फिर से शुरू करने के लिए `npm start` चलाएँ। अपने Valkey के साथ जाँचें कि `config.env` में `VALKEY_HOST` उसी का नाम बताता है, और सर्वर उस तक पहुँच सकता है।
@tab Kubernetes
```bash
kubectl get pods my-oneuptime-valkey-0
kubectl logs my-oneuptime-valkey-0 -c valkey --previous --tail=200
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli PING
```

`kubectl describe pod` में `OOMKilled` हो: `valkey.master.resources.limits.memory` बढ़ाएँ, फिर `helm upgrade` चलाएँ।
:::

## PostgreSQL स्वास्थ्य

### PostgreSQL कनेक्शन

PostgreSQL `max_connections` के करीब है। हर कनेक्शन लिए जाने के बाद यह नए कनेक्शन अस्वीकार करता है, और अनुरोध और बैकग्राउंड जॉब विफल होते हैं।

OneUptime स्वास्थ्य हर कनेक्शन को उतने कनेक्शन के सामने गिनता है जितने OneUptime का रोल खोल सकता है, और उसे एक ही नियम से आँकता है: अपने निष्कर्षों में, **स्वास्थ्य > क्षमता** पर और उसके ईमेल में, और आउटेज सूचनाओं में। 80% से यह देखने लायक है: क्षमता इसे सीमा के करीब बताती है, और मास्टर एडमिन को ईमेल करती है। 90% से इसे ठीक करना ज़रूरी है: क्षमता का ईमेल गंभीर चिह्नित होता है, और एक आउटेज सूचना भेजी जाती है। गिनती फिर से 80% से नीचे आते ही सूचना बताती है कि यह खत्म हो गया।

:::tabs
@tab Docker Compose
देखें कि कनेक्शन किसके पास हैं:

```bash
echo "SELECT usename, application_name, state, count(*) FROM pg_stat_activity GROUP BY 1, 2, 3 ORDER BY 4 DESC; SHOW max_connections;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

PgBouncer चलाएँ: `config.env` में `DATABASE_HOST=pgbouncer` और `DATABASE_PORT=6432` के साथ, `docker-compose.scale.yml` का `pgbouncer` प्रोफ़ाइल शुरू करें। या `config.env` में `POSTGRES_MAX_CONNECTIONS` बढ़ाएँ। फिर `npm start` चलाएँ।
@tab Kubernetes
देखें कि कनेक्शन किसके पास हैं:

```bash
echo "SELECT usename, application_name, state, count(*) FROM pg_stat_activity GROUP BY 1, 2, 3 ORDER BY 4 DESC; SHOW max_connections;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

अपनी Helm values में `pgbouncer.enabled: true` सेट करें। या PostgreSQL का `max_connections` बढ़ाएँ और `deployment.databaseMaxOpenConnections` घटाएँ, यानी हर पॉड के खोले जाने वाले कनेक्शन। फिर `helm upgrade` चलाएँ।
:::

### PostgreSQL कनेक्शन पूल

हर OneUptime प्रक्रिया PostgreSQL से अधिकतम एक तय संख्या में कनेक्शन खोलती है, जो उसका पूल है: डिफ़ॉल्ट रूप से 50। जाँच शुरू होते समय और समाप्त होते समय पूल भरा था, और क्वेरी ने कनेक्शन की प्रतीक्षा की। बहुत देर प्रतीक्षा करने वाली क्वेरी विफल हो जाती है। अपने कनेक्शन पकड़े रखने वाली धीमी या अवरुद्ध क्वेरी आम कारण हैं: **PostgreSQL लॉक प्रतीक्षा** और **PostgreSQL के लंबे ट्रांज़ैक्शन** उन सेशन के नाम बताते हैं जो रास्ते में हैं, इसलिए पहले उन्हें ठीक करें। जब किसी प्रक्रिया की क्वेरी विफल होने तक प्रतीक्षा करती हैं, तो उसका **PostgreSQL** निष्कर्ष कहता है कि PostgreSQL जवाब दे रहा है, फिर भी पूल भरा है, और यह समाधान उस पर भी लागू होता है।

:::tabs
@tab Docker Compose
देखें कि कौन-से कंटेनर कनेक्शन पकड़े हुए हैं, किस स्थिति में, और कौन-सी क्वेरी सबसे लंबे समय से चल रही हैं:

```bash
echo "SELECT client_addr, state, count(*) FROM pg_stat_activity WHERE datname = current_database() GROUP BY 1, 2 ORDER BY 3 DESC; SELECT pid, client_addr, now() - query_start AS running_for, left(query, 100) FROM pg_stat_activity WHERE datname = current_database() AND state <> 'idle' ORDER BY 3 DESC LIMIT 10; SHOW max_connections;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

अगर OneUptime को ज़्यादा कनेक्शन चाहिए, तो `config.env` में `DATABASE_MAX_OPEN_CONNECTIONS` को उसके डिफ़ॉल्ट 50 से ज़्यादा सेट करें, और हर कंटेनर का पूल PostgreSQL के `max_connections` (`POSTGRES_MAX_CONNECTIONS`) के भीतर रखें। फिर `npm start` चलाएँ।
@tab Kubernetes
देखें कि कौन-से पॉड कनेक्शन पकड़े हुए हैं, किस स्थिति में, और कौन-सी क्वेरी सबसे लंबे समय से चल रही हैं:

```bash
echo "SELECT client_addr, state, count(*) FROM pg_stat_activity WHERE datname = current_database() GROUP BY 1, 2 ORDER BY 3 DESC; SELECT pid, client_addr, now() - query_start AS running_for, left(query, 100) FROM pg_stat_activity WHERE datname = current_database() AND state <> 'idle' ORDER BY 3 DESC LIMIT 10; SHOW max_connections;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

अगर OneUptime को ज़्यादा कनेक्शन चाहिए, तो अपनी Helm values में `deployment.databaseMaxOpenConnections`, या किसी कंपोनेंट का अपना `databaseMaxOpenConnections` बढ़ाएँ, और हर पॉड का पूल PostgreSQL के `max_connections` के भीतर रखें। फिर `helm upgrade` चलाएँ।
:::

### PostgreSQL लॉक प्रतीक्षा

क्वेरी उन लॉक की प्रतीक्षा कर रही हैं जो दूसरी क्वेरी के पास हैं। जिन अनुरोधों और बैकग्राउंड जॉब को वही पंक्तियाँ चाहिए, वे भी उनके साथ प्रतीक्षा करते हैं। आम कारण एक लंबा ट्रांज़ैक्शन है, या किसी रुकी हुई प्रक्रिया की चलती छोड़ी गई क्वेरी।

OneUptime स्वास्थ्य का **PostgreSQL** पेज इन्हें हर एडिशन में **लॉक प्रतीक्षाएँ** के अंतर्गत दिखाता है: प्रतीक्षा करने वाली हर क्वेरी, उसका लॉक पकड़ने वाली क्वेरी, और उसे समाप्त करने वाले स्टेटमेंट। इन्हें नीचे की तरह `psql` से चलाएँ: पहला क्वेरी को रद्द करता है, और दूसरा उसका कनेक्शन समाप्त करता है, जिससे खुला छोड़ा गया ट्रांज़ैक्शन भी समाप्त हो जाता है।

:::tabs
@tab Docker Compose
हर प्रतीक्षा करती क्वेरी, उसे रोकने वाली क्वेरी, और वह कितनी देर से प्रतीक्षा कर रही है, इसकी सूची देखें:

```bash
echo "SELECT w.pid AS waiting_pid, now() - w.query_start AS waiting_for, b.pid AS blocking_pid, b.state AS blocking_state, left(b.query, 200) AS blocking_query FROM pg_stat_activity w JOIN pg_stat_activity b ON b.pid = ANY(pg_blocking_pids(w.pid)) ORDER BY 2 DESC;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

रोकने वाली क्वेरी को उसके `blocking_pid` से समाप्त करें, पहले नरमी से:

```bash
echo "SELECT pg_cancel_backend(<blocking_pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "SELECT pg_terminate_backend(<blocking_pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
हर प्रतीक्षा करती क्वेरी, उसे रोकने वाली क्वेरी, और वह कितनी देर से प्रतीक्षा कर रही है, इसकी सूची देखें:

```bash
echo "SELECT w.pid AS waiting_pid, now() - w.query_start AS waiting_for, b.pid AS blocking_pid, b.state AS blocking_state, left(b.query, 200) AS blocking_query FROM pg_stat_activity w JOIN pg_stat_activity b ON b.pid = ANY(pg_blocking_pids(w.pid)) ORDER BY 2 DESC;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

रोकने वाली क्वेरी को उसके `blocking_pid` से समाप्त करें, पहले नरमी से:

```bash
echo "SELECT pg_cancel_backend(<blocking_pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "SELECT pg_terminate_backend(<blocking_pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
:::

### PostgreSQL के लंबे ट्रांज़ैक्शन

एक ट्रांज़ैक्शन एक घंटे से ज़्यादा समय से खुला है, इसलिए vacuum वे पंक्तियाँ नहीं हटा सकता जिन्हें वह अब भी देख सकता है: टेबल और उनके इंडेक्स बढ़ते हैं, और क्वेरी धीमी हो जाती हैं। OneUptime के अपने सेशन इतनी देर तक ट्रांज़ैक्शन खुला नहीं रख सकते। उसके डेटाबेस का कोई दूसरा क्लाइंट रख सकता है: `BEGIN` के बाद खुला छोड़ा गया `psql`, लंबा `pg_dump`, कोई रिपोर्टिंग टूल, ऐसा प्रिपेयर्ड ट्रांज़ैक्शन जिसे किसी ने कमिट नहीं किया, या ऐसा रेप्लिकेशन स्लॉट जिसका स्टैंडबाय या कंज़्यूमर पीछे रह गया। निष्कर्ष बताता है कि कौन: सेशन, उसकी प्रक्रिया ID के साथ; प्रिपेयर्ड ट्रांज़ैक्शन, उसके gid के साथ; या रेप्लिकेशन स्लॉट। 6 घंटे के बाद, या जब यह vacuum को 100 मिलियन से ज़्यादा ट्रांज़ैक्शन ID पीछे रोक दे, तो इसे ठीक करना ज़रूरी है। बैकअप या रीस्टोर को पूरा होने दें, जब तक कि वह अटका न हो, और OneUptime माइग्रेशन चलाने वाले सेशन को कभी समाप्त न करें: बीच में समाप्त किया गया माइग्रेशन अगली बार शुरू होने पर फिर से शुरू से चलता है।

:::tabs
@tab Docker Compose
सबसे लंबे समय से खुले ट्रांज़ैक्शन, और प्रिपेयर्ड ट्रांज़ैक्शन की सूची देखें:

```bash
echo "SELECT pid, now() - xact_start AS open_for, usename, application_name, client_addr, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SELECT gid, prepared, owner FROM pg_prepared_xacts;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

निष्कर्ष जिस सेशन का नाम देता है, उसे उसकी प्रक्रिया ID से समाप्त करें, जिससे उसका ट्रांज़ैक्शन रोलबैक हो जाता है। प्रिपेयर्ड ट्रांज़ैक्शन को उसके gid से कमिट या रोलबैक करें, जैसे उसे तैयार करने वाला एप्लिकेशन करता:

```bash
echo "SELECT pg_terminate_backend(<pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "ROLLBACK PREPARED '<gid>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

जिस रेप्लिकेशन स्लॉट का स्टैंडबाय या कंज़्यूमर अब नहीं है, उसे वैसे हटाएँ जैसा [PostgreSQL रेप्लिकेशन स्लॉट](#postgresql-रेप्लिकेशन-स्लॉट) में दिखाया गया है।
@tab Kubernetes
सबसे लंबे समय से खुले ट्रांज़ैक्शन, और प्रिपेयर्ड ट्रांज़ैक्शन की सूची देखें:

```bash
echo "SELECT pid, now() - xact_start AS open_for, usename, application_name, client_addr, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SELECT gid, prepared, owner FROM pg_prepared_xacts;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

निष्कर्ष जिस सेशन का नाम देता है, उसे उसकी प्रक्रिया ID से समाप्त करें, जिससे उसका ट्रांज़ैक्शन रोलबैक हो जाता है। प्रिपेयर्ड ट्रांज़ैक्शन को उसके gid से कमिट या रोलबैक करें, जैसे उसे तैयार करने वाला एप्लिकेशन करता:

```bash
echo "SELECT pg_terminate_backend(<pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "ROLLBACK PREPARED '<gid>';" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

जिस रेप्लिकेशन स्लॉट का स्टैंडबाय या कंज़्यूमर अब नहीं है, उसे वैसे हटाएँ जैसा [PostgreSQL रेप्लिकेशन स्लॉट](#postgresql-रेप्लिकेशन-स्लॉट) में दिखाया गया है।
:::

### PostgreSQL टेबल ब्लोट

एक टेबल में एक मिलियन से ज़्यादा मृत पंक्तियाँ हैं, जो उसकी लाइव पंक्तियों के पाँचवें हिस्से से ज़्यादा हैं, और vacuum ने एक दिन से उसे साफ़ नहीं किया है। मृत पंक्तियाँ वे हैं जो अपडेट और डिलीट पीछे छोड़ जाते हैं, जब तक vacuum उन्हें हटा न दे: तब तक टेबल और उसके इंडेक्स बढ़ते हैं, और उसे पढ़ने वाली क्वेरी धीमी हो जाती हैं। जब कोई चीज़ vacuum को रोके रखती है, तो निष्कर्ष उसका नाम बताता है: पहले उसे समाप्त करें, जैसा [PostgreSQL के लंबे ट्रांज़ैक्शन](#postgresql-के-लंबे-ट्रांज़ैक्शन) में दिखाया गया है, क्योंकि vacuum ऐसी पंक्ति नहीं हटा सकता जो अब भी रोकी हुई है।

:::tabs
@tab Docker Compose
सबसे ज़्यादा मृत पंक्तियों वाली टेबल, हर एक पर पिछली बार vacuum कब चला, और autovacuum चालू है या नहीं, यह देखें:

```bash
echo "SELECT relname, n_dead_tup, n_live_tup, last_autovacuum, last_vacuum FROM pg_stat_user_tables ORDER BY n_dead_tup DESC LIMIT 10; SHOW autovacuum;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

निष्कर्ष जिस टेबल का नाम देता है, उस पर vacuum चलाएँ:

```bash
echo 'VACUUM (VERBOSE, ANALYZE) "<table>";' | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

अगर ऐसा फिर हो, तो जाँचें कि autovacuum चालू है, PostgreSQL के लिए भी और उस टेबल के लिए भी।
@tab Kubernetes
सबसे ज़्यादा मृत पंक्तियों वाली टेबल, हर एक पर पिछली बार vacuum कब चला, और autovacuum चालू है या नहीं, यह देखें:

```bash
echo "SELECT relname, n_dead_tup, n_live_tup, last_autovacuum, last_vacuum FROM pg_stat_user_tables ORDER BY n_dead_tup DESC LIMIT 10; SHOW autovacuum;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

निष्कर्ष जिस टेबल का नाम देता है, उस पर vacuum चलाएँ:

```bash
echo 'VACUUM (VERBOSE, ANALYZE) "<table>";' | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

अगर ऐसा फिर हो, तो जाँचें कि autovacuum चालू है, PostgreSQL के लिए भी और उस टेबल के लिए भी।
:::

### PostgreSQL ट्रांज़ैक्शन ID आयु

PostgreSQL ट्रांज़ैक्शन को नंबर देता है, और नंबर खत्म होने से पहले उसे पुरानी पंक्तियाँ फ़्रीज़ करनी होती हैं। जब autovacuum साथ नहीं दे पाता, तो सबसे पुरानी ट्रांज़ैक्शन ID सीमा की ओर बढ़ती है, जहाँ PostgreSQL डेटा की सुरक्षा के लिए राइट लेना बंद कर देता है। आम कारण: autovacuum बंद है या बहुत धीमा है, या लंबे समय से खुला कोई ट्रांज़ैक्शन उसे पंक्तियाँ फ़्रीज़ करने से रोकता है।

:::tabs
@tab Docker Compose
हर डेटाबेस की आयु, सबसे पुरानी टेबल, और खुले रहने वाले ट्रांज़ैक्शन देखें:

```bash
echo "SELECT datname, age(datfrozenxid) FROM pg_database ORDER BY 2 DESC; SELECT relname, age(relfrozenxid) FROM pg_class WHERE relkind = 'r' ORDER BY 2 DESC LIMIT 10; SELECT pid, now() - xact_start AS open_for, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SHOW autovacuum;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

घंटों से खुले ट्रांज़ैक्शन को `pg_terminate_backend(<pid>)` से समाप्त करें, और सबसे पुरानी टेबल फ़्रीज़ करें:

```bash
echo 'VACUUM (FREEZE, VERBOSE) "<table>";' | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
हर डेटाबेस की आयु, सबसे पुरानी टेबल, और खुले रहने वाले ट्रांज़ैक्शन देखें:

```bash
echo "SELECT datname, age(datfrozenxid) FROM pg_database ORDER BY 2 DESC; SELECT relname, age(relfrozenxid) FROM pg_class WHERE relkind = 'r' ORDER BY 2 DESC LIMIT 10; SELECT pid, now() - xact_start AS open_for, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SHOW autovacuum;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

घंटों से खुले ट्रांज़ैक्शन को `pg_terminate_backend(<pid>)` से समाप्त करें, और सबसे पुरानी टेबल फ़्रीज़ करें:

```bash
echo 'VACUUM (FREEZE, VERBOSE) "<table>";' | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
:::

### PostgreSQL डिस्क

PostgreSQL का वॉल्यूम भर रहा है, या PostgreSQL ने एक राइट अस्वीकार कर दिया क्योंकि उसकी डिस्क भरी है। हर घटना, अलर्ट, मॉनिटर स्थिति बदलाव और ऑन-कॉल इवेंट PostgreSQL में सहेजा जाता है। डिस्क भरते ही यह हर राइट अस्वीकार करता है, और जब अपना WAL नहीं लिख पाता तो रुक जाता है: OneUptime भी उसके साथ रुक जाता है। OneUptime हर डेटाबेस और WAL को वॉल्यूम के आकार के सामने गिनता है: 80% उपयोग से देखने लायक, 90% से ठीक करना ज़रूरी। **स्वास्थ्य > क्षमता** मास्टर एडमिन को ईमेल भी करता है। अस्वीकार किया गया राइट, किसी भी इंस्टॉलेशन पर, आख़िरी बार के बाद 10 मिनट तक बताया जाता है। जब कोई ऐसा रेप्लिकेशन स्लॉट जिसका कोई उपयोग नहीं करता, वॉल्यूम पर WAL रखे रहता है, तो निष्कर्ष उसका नाम बताता है: [PostgreSQL रेप्लिकेशन स्लॉट](#postgresql-रेप्लिकेशन-स्लॉट) देखें।

:::tabs
@tab Docker Compose
बंडल किया गया PostgreSQL अपना डेटा `postgres` वॉल्यूम में, सर्वर की अपनी डिस्क पर रखता है, जिस पर **ClickHouse डिस्क** निष्कर्ष पहले से नज़र रखता है। देखें कि डिस्क कितनी भरी है, और जगह किसने ली है:

```bash
df -h
echo "SELECT datname, pg_size_pretty(pg_database_size(datname)) FROM pg_database ORDER BY pg_database_size(datname) DESC; SELECT pg_size_pretty(sum(size)) AS wal FROM pg_ls_waldir();" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

सर्वर की डिस्क पर जगह खाली करें, या उसे बढ़ाएँ। जब PostgreSQL की अपनी डिस्क हो, तो `config.env` में `POSTGRES_VOLUME_SIZE_BYTES` को उसके आकार पर सेट करें (`500G`, `500Gi`, या बाइट) और `npm start` चलाएँ, ताकि OneUptime बता सके कि वह कितनी भरी है। डिस्क बढ़ाने पर इसे फिर से सेट करें।
@tab Kubernetes
चार्ट OneUptime को PostgreSQL के वॉल्यूम का आकार बताता है: `postgresql.primary.persistence.size` (डिफ़ॉल्ट रूप से 25Gi), या CloudNativePG के साथ `postgresOperator.cnpg.persistence.size`। अपने खुद के PostgreSQL के लिए, `externalPostgres.volumeSize` को उसकी डिस्क के आकार पर सेट करें। देखें कि वॉल्यूम कितना भरा है, और उसकी StorageClass उसे बढ़ा सकती है या नहीं:

```bash
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
kubectl get storageclass -o custom-columns=NAME:.metadata.name,EXPANSION:.allowVolumeExpansion
```

अपनी Helm values में आकार बढ़ाएँ और `helm upgrade` चलाएँ: जब वॉल्यूम की StorageClass वॉल्यूम विस्तार की अनुमति देती है, तो वॉल्यूम अपनी जगह पर ही बढ़ जाता है। अपने खुद के PostgreSQL की डिस्क वहीं बढ़ाएँ जहाँ वह चलता है, फिर `externalPostgres.volumeSize` को उसके नए आकार पर सेट करें।

`local-path` (जिसे k3s इस्तेमाल करता है), `hostPath` या NFS जैसा स्टोरेज वॉल्यूम को उसके आकार तक सीमित नहीं रखता: तब ऊपर का `df` उसके नीचे की डिस्क दिखाता है, जिसमें निष्कर्ष की गिनती से ज़्यादा जगह होती है। अपनी Helm values में `extraEnv` से OneUptime को उस डिस्क का आकार बताएँ, `helm upgrade` चलाएँ, और डिस्क बढ़ाने पर इसे फिर से सेट करें:

```yaml title="values.yaml"
extraEnv:
  - name: POSTGRES_VOLUME_SIZE_BYTES
    value: 2Ti
```

जब ClickHouse भी अपना डेटा उसी डिस्क पर रखता है, तो **ClickHouse डिस्क** निष्कर्ष पूरी डिस्क पर नज़र रखता है।
:::

### PostgreSQL रेप्लिकेशन स्लॉट

एक रेप्लिकेशन स्लॉट हर वह WAL सेगमेंट रखता है जो उसके स्टैंडबाय या कंज़्यूमर को अभी तक नहीं मिला। जब स्लॉट का कोई उपयोग नहीं करता, जैसे कोई हटाया गया स्टैंडबाय या रुका हुआ बैकअप या चेंज-डेटा-कैप्चर टूल, तो वह उन्हें हमेशा के लिए रखता है, और PostgreSQL की डिस्क भर जाती है। निष्कर्ष ऐसे स्लॉट का नाम बताता है जिसका कोई उपयोग नहीं करता और जो 1 GB से ज़्यादा WAL रखता है, और 10 GB या वॉल्यूम के पाँचवें हिस्से के बाद उसे ठीक करना ज़रूरी बताता है। इसे तभी हटाएँ जब किसी को इसकी ज़रूरत न हो। अगर किसी स्टैंडबाय या टूल को अब भी इसकी ज़रूरत है, तो उसे वापस चालू करें ताकि वह बराबरी पर आ जाए।

:::tabs
@tab Docker Compose
स्लॉट, हर स्लॉट का कोई उपयोग करता है या नहीं, और हर एक कितना WAL रखता है, इसकी सूची देखें:

```bash
echo "SELECT slot_name, slot_type, active, pg_size_pretty(pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn)) AS retained FROM pg_replication_slots ORDER BY pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn) DESC NULLS LAST;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

निष्कर्ष जिस स्लॉट का नाम देता है, उसे हटाएँ:

```bash
echo "SELECT pg_drop_replication_slot('<slot>');" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
स्लॉट, हर स्लॉट का कोई उपयोग करता है या नहीं, और हर एक कितना WAL रखता है, इसकी सूची देखें:

```bash
echo "SELECT slot_name, slot_type, active, pg_size_pretty(pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn)) AS retained FROM pg_replication_slots ORDER BY pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn) DESC NULLS LAST;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

निष्कर्ष जिस स्लॉट का नाम देता है, उसे हटाएँ:

```bash
echo "SELECT pg_drop_replication_slot('<slot>');" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

अपने खुद के PostgreSQL के साथ, वही स्टेटमेंट अपने क्लाइंट से चलाएँ।
:::

### PostgreSQL रीड रेप्लिका

OneUptime केवल-पढ़ने वाली क्वेरी रीड रेप्लिका को भेजता है, और रेप्लिका जवाब नहीं देती, इसलिए वे इसके बजाय प्राइमरी पर जाती हैं। कुछ नहीं खोता, पर सारा काम प्राइमरी करता है।

:::tabs
@tab Docker Compose
`config.env` में `DATABASE_READ_REPLICA_HOST` और `DATABASE_READ_REPLICA_PORT` रेप्लिका का नाम देते हैं। देखें कि ये क्या हैं, और ऐप उस तक क्यों नहीं पहुँच सका:

```bash
grep -E '^DATABASE_READ_REPLICA_(HOST|PORT)=' config.env
npm run logs -- app | grep -i replica
```

रेप्लिका शुरू करें, या उसका पता ठीक करें, फिर `npm start` चलाएँ। इसका उपयोग बंद करने के लिए, `DATABASE_READ_REPLICA_HOST` खाली करें और `npm start` चलाएँ।
@tab Kubernetes
CloudNativePG के साथ, जब `postgresOperator.cnpg.instances` 1 से ज़्यादा हो, तो चार्ट OneUptime को उसकी केवल-पढ़ने वाली Service की ओर इंगित करता है। अपने खुद के PostgreSQL के साथ, `externalPostgres.readReplica.host` और `externalPostgres.readReplica.port` रेप्लिका का नाम देते हैं। देखें कि रेप्लिका चल रही हैं या नहीं:

```bash
kubectl get pods -l cnpg.io/cluster
kubectl logs deploy/my-oneuptime-app --tail=200 | grep -i replica
```

रेप्लिका शुरू करें, या उसका पता ठीक करें, फिर `helm upgrade` चलाएँ। इसका उपयोग बंद करने के लिए, `postgresOperator.cnpg.readReplica.enabled: false` सेट करें, या `externalPostgres.readReplica.host` खाली करें।
:::

### PostgreSQL सत्र सेटिंग्स

`DATABASE_LOCK_TIMEOUT_MS` और `DATABASE_DISABLE_JIT` सेट होने पर, कनेक्ट होते समय OneUptime PostgreSQL से `lock_timeout` और `jit=off` माँगता है। PostgreSQL के आगे के किसी कनेक्शन पूलर, जैसे आपके अपने PgBouncer, ने इन्हें हटा दिया, इसलिए कोई क्वेरी लॉक के लिए अनंत समय तक प्रतीक्षा कर सकती है।

:::tabs
@tab Docker Compose
अपने क्लाइंट से अपने पूलर के ज़रिए कनेक्ट करें और `SHOW lock_timeout; SHOW jit;` चलाकर देखें कि एक सेशन को क्या मिलता है। इन्हें डेटाबेस पर सेट करें, ताकि पूलर कुछ भी हटाए, हर सेशन को ये मिलें:

```bash
echo "ALTER DATABASE \"<database>\" SET lock_timeout = '3s'; ALTER DATABASE \"<database>\" SET jit = off;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

या अपने PgBouncer के कॉन्फ़िगरेशन में `ignore_startup_parameters` में `options` जोड़ें।
@tab Kubernetes
चार्ट का अपना PgBouncer इन्हें पहले से आगे भेजता है (`pgbouncer.ignoreStartupParameters`), और उसका PostgreSQL `lock_timeout` के साथ आता है। अपने खुद के पूलर या PostgreSQL के साथ, इन्हें डेटाबेस पर सेट करें:

```bash
echo "ALTER DATABASE \"<database>\" SET lock_timeout = '3s'; ALTER DATABASE \"<database>\" SET jit = off;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

बाहरी PostgreSQL के लिए, वही स्टेटमेंट अपने क्लाइंट से चलाएँ।
:::

### PostgreSQL TLS प्रमाणपत्र

OneUptime, PostgreSQL के प्रमाणपत्र की जाँच किए बिना TLS पर उससे कनेक्ट होता है। कनेक्शन एन्क्रिप्टेड है, लेकिन जो भी इन दोनों के बीच आ सके, वह डेटाबेस होने का दिखावा कर सकता है और पढ़ सकता है कि OneUptime उसे क्या भेजता है। प्रमाणपत्र की जाँच शुरू होने के बाद OneUptime तभी कनेक्ट होता है जब आपके दिए CA ने, या कोई CA न देने पर किसी सार्वजनिक CA ने, उस होस्ट के लिए प्रमाणपत्र पर हस्ताक्षर किए हों जिससे वह कनेक्ट होता है।

:::tabs
@tab Docker Compose
देखें कि `config.env` क्या माँगता है:

```bash
grep -E '^DATABASE_SSL_(ENABLED|REJECT_UNAUTHORIZED|CA)=' config.env
```

`DATABASE_SSL_REJECT_UNAUTHORIZED=true` सेट करें, PostgreSQL के प्रमाणपत्र पर हस्ताक्षर करने वाले CA को `DATABASE_SSL_CA` में रखें, जब तक कि किसी सार्वजनिक CA ने हस्ताक्षर न किए हों, और `npm start` चलाएँ। जब प्रमाणपत्र जाँच में पास नहीं होता, तो OneUptime कनेक्ट नहीं होता, और ऐप का लॉग कारण बताता है:

```bash
npm run logs -- app | grep "TLS failed"
```
@tab Kubernetes
देखें कि ऐप को आपकी values से क्या मिलता है:

```bash
kubectl get deploy my-oneuptime-app -o yaml | grep -A 1 DATABASE_SSL_REJECT_UNAUTHORIZED
```

`externalPostgres.ssl.verify: true` सेट करें, PostgreSQL के प्रमाणपत्र पर हस्ताक्षर करने वाले CA को `externalPostgres.ssl.ca` में रखें, जब तक कि किसी सार्वजनिक CA ने हस्ताक्षर न किए हों, और `helm upgrade` चलाएँ। जब प्रमाणपत्र जाँच में पास नहीं होता, तो OneUptime कनेक्ट नहीं होता, और ऐप और migrate Job का लॉग कारण बताता है:

```bash
kubectl logs deploy/my-oneuptime-app --tail=200 | grep "TLS failed"
```
:::

## Valkey का स्वास्थ्य

### Valkey निष्कासन नीति

जब Valkey का `maxmemory-policy` `noeviction` नहीं होता, तो वह जगह बनाने के लिए कुंजियाँ हटा देता है। OneUptime के लॉक और काउंटर Valkey में रहते हैं, इसलिए वह बिना कुछ बताए कोई लॉक या काउंटर हटा सकता है।

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli CONFIG GET maxmemory-policy'
```

OneUptime का अपना Valkey `noeviction` के साथ शुरू होता है। अपने खुद के Valkey के साथ, उसके कॉन्फ़िगरेशन में `maxmemory-policy noeviction` सेट करें।
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli CONFIG GET maxmemory-policy
```

चार्ट का Valkey `noeviction` के साथ शुरू होता है: अगर आप `valkey.commonConfiguration` सेट करते हैं, तो इसे बनाए रखें। अपने खुद के या मैनेज्ड Valkey के साथ, वहाँ `maxmemory-policy noeviction` सेट करें।
:::

### Valkey मेमोरी

Valkey अपनी `maxmemory` के करीब है, या उसकी कोई सीमा ही नहीं है। भर जाने पर वह राइट अस्वीकार करता है: कोई साइन इन नहीं कर सकता, और टेलीमेट्री अस्वीकार होती है।

OneUptime स्वास्थ्य इसे एक ही नियम से आँकता है: अपने निष्कर्षों में, **स्वास्थ्य > क्षमता** पर और उसके ईमेल में, और आउटेज सूचनाओं में। `maxmemory` के 70% से यह देखने लायक है: क्षमता इसे सीमा के करीब बताती है, और मास्टर एडमिन को ईमेल करती है। 85% से इसे ठीक करना ज़रूरी है: वहाँ OneUptime टेलीमेट्री अस्वीकार करता है (`TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT`; जब आप इसे कम सेट करते हैं, तो इसकी अपनी सीमा से ही इसे ठीक करना ज़रूरी हो जाता है), क्षमता का ईमेल गंभीर चिह्नित होता है, और एक आउटेज सूचना भेजी जाती है। Valkey के फिर से 70% से नीचे आते ही सूचना बताती है कि यह खत्म हो गया। बिना `maxmemory` वाला Valkey भी देखने लायक है: वह तब तक बढ़ता है जब तक उसके सर्वर की मेमोरी खत्म नहीं हो जाती, और फिर उसे बंद कर दिया जाता है।

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO memory' | grep -E 'used_memory_human|maxmemory_human'
```

`config.env` में `VALKEY_MAX_MEMORY` बढ़ाएँ (खाली होने पर `2gb`), फिर `npm start` चलाएँ। OneUptime वहाँ न टेलीमेट्री रखता है और न बैकग्राउंड जॉब, इसलिए पता करें कि उसे क्या भर रहा है, जैसे उसी Valkey का इस्तेमाल करने वाला कोई और प्रोग्राम।
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO memory | grep -E 'used_memory_human|maxmemory_human'
```

`valkey.master.resources.limits.memory` बढ़ाएँ (Valkey की `maxmemory` इसका एक हिस्सा है), या `valkey.maxmemory` सेट करें। फिर `helm upgrade` चलाएँ।
:::

### Valkey कुंजी निष्कासन

Valkey ने जगह बनाने के लिए कुंजियाँ हटा दी हैं, और उनके साथ रेट लिमिट काउंटर, लॉक या कैश किया गया डेटा भी। ऐसा तब होता है जब निष्कासन नीति `noeviction` नहीं होती और मेमोरी भरी होती है। दोनों ठीक करें, जैसा [Valkey निष्कासन नीति](#valkey-निष्कासन-नीति) और [Valkey मेमोरी](#valkey-मेमोरी) में है।

Valkey शुरू होने के समय से अपनी हटाई गई कुंजियाँ गिनता है। OneUptime स्वास्थ्य बताता है कि उसने पिछले 30 मिनट में कितनी कुंजियाँ हटाईं, साथ में शुरू होने के बाद की गिनती भी: वह हर कुछ मिनट में Valkey के काउंटर की एक रीडिंग Valkey में रखता है, और उनकी तुलना करता है। आखिरी निष्कासन के आधे घंटे बाद निष्कर्ष हट जाता है, और आउटेज सूचना भी, Valkey को रीस्टार्ट किए बिना। पहले की कोई रीडिंग न होने पर, एक घंटे से कम पहले शुरू हुए Valkey की गिनती हाल की मानी जाती है; उससे ज़्यादा समय से चल रहे Valkey की गिनती नहीं बताई जाती, क्योंकि OneUptime नहीं बता सकता कि निष्कासन कब हुआ।

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO stats' | grep evicted_keys
```
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO stats | grep evicted_keys
```
:::

### Valkey अस्वीकृत कनेक्शन

Valkey ने कनेक्शन अस्वीकार किए, क्योंकि वह `maxclients` तक पहुँच गया। हर ऐप और वर्कर कनेक्शन गिना जाता है।

हटाई गई कुंजियों की तरह, OneUptime स्वास्थ्य बताता है कि उसने पिछले 30 मिनट में कितने कनेक्शन अस्वीकार किए, और आखिरी के आधे घंटे बाद निष्कर्ष हट जाता है। उस समय में 100 से इसे ठीक करना ज़रूरी है।

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO clients' | grep -E 'connected_clients|maxclients'
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO stats' | grep rejected_connections
```

कम `app` और `worker` कंटेनर चलाएँ, या अपने खुद के Valkey के कॉन्फ़िगरेशन में `maxclients` बढ़ाएँ।
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO clients | grep -E 'connected_clients|maxclients'
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO stats | grep rejected_connections
```

ऐप, वर्कर और टेलीमेट्री राइटर जितनी अधिकतम रेप्लिका तक स्केल होते हैं, उसे घटाएँ, या `valkey.commonConfiguration` से `maxclients` बढ़ाएँ, फिर `helm upgrade` चलाएँ।
:::

### Valkey पर्सिस्टेंस

Valkey अपनी डिस्क पर नहीं लिख सका। जब तक वह लिख नहीं पाता, वह हर राइट को `MISCONF` त्रुटि के साथ अस्वीकार कर सकता है। आम कारण: भरी डिस्क, ऐसा वॉल्यूम जिस पर वह नहीं लिख सकता, या ऐसा होस्ट जो उसे fork नहीं करने देता।

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO persistence' | grep -E 'status|last_bgsave|aof_last'
npm run logs -- valkey
df -h
```

सर्वर पर जगह खाली करें। अगर लॉग कहता है कि fork विफल रहा, तो होस्ट पर `sysctl` से `vm.overcommit_memory = 1` सेट करें। फिर `npm start` चलाएँ।
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO persistence | grep -E 'status|last_bgsave|aof_last'
kubectl logs my-oneuptime-valkey-0 -c valkey --tail=200
```

वॉल्यूम भरा हो: `valkey.master.persistence.size` बढ़ाएँ, फिर `helm upgrade` चलाएँ।
:::

### Valkey रीस्टार्ट हुआ

Valkey पिछले एक दिन में रीस्टार्ट हुआ: इसका कंटेनर या पॉड रीस्टार्ट हुआ, मेमोरी के कारण बंद किया गया या किसी दूसरे नोड पर ले जाया गया, या इसका सर्वर रीबूट हुआ। डिफ़ॉल्ट रूप से Valkey डिस्क पर कुछ नहीं रखता, इसलिए यह खाली लौटता है। क्यू का कोई जॉब नहीं खोता, क्योंकि OneUptime की क्यू PostgreSQL में हैं। Valkey में रखे कैश, रेट लिमिट के काउंटर और लॉक OneUptime चलते-चलते फिर से बना लेता है, इसलिए करना यह है कि इसके रीस्टार्ट होने का कारण ढूँढें।

Valkey अपना डेटा रीस्टार्ट के बाद भी बनाए रख सकता है, पर इसकी एक कीमत है: यह हर बदलाव डिस्क पर लिखता है, हर सेकंड सिंक होने वाली एक append-only फ़ाइल में, जो डिस्क की जगह लेती है और धीमी डिस्क पर थोड़ी देरी जोड़ती है। Kubernetes पर इसकी मेमोरी सीमा भी कम रखी जाती है, ताकि फ़ाइल को फिर से लिखने की जगह रहे।

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO server' | grep uptime_in_seconds
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO persistence' | grep aof_enabled
npm run logs -- valkey
```

Valkey का डेटा रीस्टार्ट के बाद भी बनाए रखने के लिए `config.env` में `VALKEY_APPEND_ONLY=yes` सेट करें, फिर `npm start` चलाएँ। इसे चालू करने के लिए Valkey एक बार रीस्टार्ट होता है, और उस रीस्टार्ट में उसका डेटा नहीं बचता।
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO server | grep uptime_in_seconds
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO persistence | grep aof_enabled
kubectl describe pod my-oneuptime-valkey-0
```

Valkey का डेटा रीस्टार्ट के बाद भी बनाए रखने के लिए किसी तेज़ डिस्क पर `valkey.master.persistence.enabled: true` सेट करें, फिर `helm upgrade` चलाएँ। Kubernetes किसी अपग्रेड को Valkey StatefulSet में वॉल्यूम नहीं जोड़ने देता, इसलिए उससे पहले StatefulSet हटाएँ और उसका पॉड चलता रहने दें: `kubectl delete statefulset my-oneuptime-valkey --cascade=orphan`।
:::

## ClickHouse स्वास्थ्य

### ClickHouse इंसर्ट बैकप्रेशर

ClickHouse इंसर्ट अस्वीकार कर रहा है, इसलिए OneUptime टेलीमेट्री रोके रखता है और उसके वर्कर प्रतीक्षा करते हैं। आम कारण: उसकी डिस्क लगभग भरी है, मर्ज पीछे हैं ([ClickHouse सक्रिय पार्ट्स](#clickhouse-सक्रिय-पार्ट्स)), या एक साथ बहुत ज़्यादा इंसर्ट चल रहे हैं।

:::tabs
@tab Docker Compose
```bash
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10; SELECT count() AS merges FROM system.merges;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
npm run logs -- clickhouse
```

डिस्क पर जगह खाली करें, फिर `config.env` में `TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS` घटाएँ ताकि एक साथ कम इंसर्ट चलें, और `npm start` चलाएँ।
@tab Kubernetes
```bash
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10; SELECT count() AS merges FROM system.merges;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --tail=200
```

जब डिस्क लगभग भरी हो, तो `clickhouse.persistence.size` बढ़ाएँ, और `app.telemetryFanInMaxConcurrentInserts` (और `worker.enabled` के साथ `worker.telemetryFanInMaxConcurrentInserts`) घटाएँ ताकि एक साथ कम इंसर्ट चलें। फिर `helm upgrade` चलाएँ।
:::

OneUptime स्वास्थ्य के **ClickHouse** पेज पर, **ClickHouse क्षमता** डिस्क और हर टेबल में क्या है, यह दिखाता है, और **म्यूटेशन और मर्ज** चल रहे मर्ज और इंसर्ट व मर्ज को सीमित करने वाली सेटिंग्स दिखाता है।

### ClickHouse म्यूटेशन

ClickHouse म्यूटेशन नहीं चला सका: वे `ALTER TABLE ... DELETE` और `UPDATE` स्टेटमेंट जिनका उपयोग प्रतिधारण और सफ़ाई करते हैं। विफल म्यूटेशन का फिर से प्रयास किया जाता है, और वह अपनी टेबल पर अपने बाद वाले म्यूटेशन को रोके रखता है।

OneUptime स्वास्थ्य का **ClickHouse** पेज इन्हें हर एडिशन में **म्यूटेशन और मर्ज** के अंतर्गत दिखाता है: हर म्यूटेशन जिसे ClickHouse ने पूरा नहीं किया, हर एक क्यों विफल हुआ, और उसे ख़त्म करने वाला स्टेटमेंट। जिस कारण से वह विफल हुआ, उसे ठीक करें, अक्सर भरी डिस्क। जो सफल नहीं हो सकता, उसे ख़त्म करने के लिए उसका स्टेटमेंट नीचे की तरह `clickhouse-client` से चलाएँ।

:::tabs
@tab Docker Compose
विफल म्यूटेशन की सूची देखें, हर एक के विफल होने के कारण के साथ:

```bash
echo "SELECT database, table, mutation_id, command, latest_fail_reason FROM system.mutations WHERE is_done = 0 AND latest_fail_reason != '' FORMAT Vertical;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

`latest_fail_reason` जो बताता है उसे ठीक करें, अक्सर भरी डिस्क। जो म्यूटेशन सफल नहीं हो सकता, उसे रोकने के लिए पेज पर दिखाया गया स्टेटमेंट उद्धरण चिह्नों के बीच रखें:

```bash
echo "KILL MUTATION WHERE database = '<database>' AND table = '<table>' AND mutation_id = '<mutation_id>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
@tab Kubernetes
विफल म्यूटेशन की सूची देखें, हर एक के विफल होने के कारण के साथ:

```bash
echo "SELECT database, table, mutation_id, command, latest_fail_reason FROM system.mutations WHERE is_done = 0 AND latest_fail_reason != '' FORMAT Vertical;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

`latest_fail_reason` जो बताता है उसे ठीक करें, अक्सर भरी डिस्क। जो म्यूटेशन सफल नहीं हो सकता, उसे रोकने के लिए पेज पर दिखाया गया स्टेटमेंट उद्धरण चिह्नों के बीच रखें:

```bash
echo "KILL MUTATION WHERE database = '<database>' AND table = '<table>' AND mutation_id = '<mutation_id>';" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
:::

### ClickHouse सक्रिय पार्ट्स

हर इंसर्ट एक पार्ट लिखता है, और ClickHouse बैकग्राउंड में पार्ट्स को मर्ज करता है। जिस पार्टीशन में बहुत ज़्यादा सक्रिय पार्ट्स हों, उसका मतलब है कि मर्ज पीछे हैं; 300 पर ClickHouse उसमें इंसर्ट अस्वीकार कर देता है। आम कारण: बहुत सारे छोटे इंसर्ट, या ऐसा ClickHouse जिसके पास अपने मर्ज के लिए CPU या डिस्क की गति कम है।

:::tabs
@tab Docker Compose
```bash
echo "SELECT database, table, partition, count() AS parts FROM system.parts WHERE active GROUP BY 1, 2, 3 ORDER BY parts DESC LIMIT 10;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

OneUptime पहले से टेलीमेट्री इंसर्ट को बैच करता है। बैच बड़े और कम करें: `config.env` में `TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS=1` सेट करें, फिर `npm start` चलाएँ। तब इंसर्ट एक के बाद एक चलते हैं, हर एक में इस बीच आया डेटा होता है, और नई टेलीमेट्री एक-दो सेकंड बाद दिखती है। अगर मर्ज फिर भी पीछे रहें, तो सर्वर को ज़्यादा CPU दें।
@tab Kubernetes
```bash
echo "SELECT database, table, partition, count() AS parts FROM system.parts WHERE active GROUP BY 1, 2, 3 ORDER BY parts DESC LIMIT 10;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

OneUptime पहले से टेलीमेट्री इंसर्ट को बैच करता है। जब सिर्फ़ एक पॉड टेलीमेट्री लेता हो, तब बैच बड़े और कम करें: `app.telemetryFanInMaxConcurrentInserts` को `1` पर सेट करें (`worker.enabled` के साथ `worker` के अंतर्गत भी यही)। तब इंसर्ट एक के बाद एक चलते हैं, हर एक में इस बीच आया डेटा होता है, और नई टेलीमेट्री एक-दो सेकंड बाद दिखती है। ऐसे कई पॉड हों, तो इसे `4` पर रहने दें: ClickHouse उनके इंसर्ट खुद जोड़ता है, और कम संख्या से ज़्यादा पार्ट्स बन सकते हैं। `clickhouse.resources` से ClickHouse को ज़्यादा CPU दें। फिर `helm upgrade` चलाएँ।
:::

### ClickHouse डिस्क

ClickHouse की डिस्क भर रही है। भर जाने पर ClickHouse टेलीमेट्री सहेजना बंद कर देता है।

:::tabs
@tab Docker Compose
```bash
echo "SELECT name, path, formatReadableSize(free_space) AS free, formatReadableSize(total_space) AS total FROM system.disks;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
df -h
```

सर्वर की डिस्क को ज़्यादा जगह दें, या OneUptime से कम रखवाएँ: OneUptime स्वास्थ्य के **ClickHouse** पेज पर **ClickHouse क्षमता नीति** के अंतर्गत स्वचालित सफ़ाई चालू करें, और सबसे ज़्यादा भेजने वाले प्रोजेक्ट का प्रतिधारण छोटा करें।
@tab Kubernetes
```bash
echo "SELECT name, path, formatReadableSize(free_space) AS free, formatReadableSize(total_space) AS total FROM system.disks;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl get pvc
```

`clickhouse.persistence.size` बढ़ाएँ और `helm upgrade` चलाएँ: जब स्टोरेज क्लास अनुमति देती है, तो चार्ट वॉल्यूम को अपनी जगह पर ही बढ़ा देता है। या OneUptime स्वास्थ्य के **ClickHouse** पेज पर **ClickHouse क्षमता नीति** के अंतर्गत स्वचालित सफ़ाई चालू करें।
:::

जिस डिस्क के जल्द भरने का अनुमान है, उसका भी यही समाधान है: [जब यह भर जाए](/docs/self-hosted/clickhouse-disk#जब-यह-भर-जाए) बताता है कि OneUptime इसका अनुमान कैसे लगाता है।

### ClickHouse स्कीमा

हर अपग्रेड ClickHouse की टेबल को रिलीज़ के मॉडल से सिंक करता है। सिंक केवल जोड़ता है: जिस कॉलम का प्रकार मॉडल से अलग है, वह वैसा ही रहता है, और जिस मटीरियलाइज़्ड व्यू को वह नहीं बना सकता, उसे छोड़ दिया जाता है, इसलिए वह व्यू जो टेलीमेट्री भरता है, वह भरनी बंद हो जाती है। OneUptime स्वास्थ्य का **माइग्रेशन** पेज बताता है कि पिछला सिंक क्या नहीं कर सका। रिलीज़ का कोई डेटा माइग्रेशन इसे अब भी बदल सकता है। जब कोई न बचे, तो उस पेज की सूची के साथ OneUptime के GitHub पर एक issue खोलें: कॉलम बदलना, या व्यू फिर से बनाना, डेटा माइग्रेशन का काम है।

:::tabs
@tab Docker Compose
OneUptime शुरू होते समय स्कीमा सिंक करता है। पढ़ें कि सिंक ने क्या लॉग किया, और ClickHouse में कॉलम का प्रकार:

```bash
npm run logs -- app | grep "ClickHouse schema sync"
echo "SELECT database, table, name, type FROM system.columns WHERE table = '<table>' AND name = '<column>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
@tab Kubernetes
चार्ट का migrate Job हर `helm upgrade` पर एक बार स्कीमा सिंक करता है। पढ़ें कि सिंक ने क्या लॉग किया, और ClickHouse में कॉलम का प्रकार:

```bash
kubectl logs -l app=my-oneuptime-migrate --tail=-1 | grep "ClickHouse schema sync"
echo "SELECT database, table, name, type FROM system.columns WHERE table = '<table>' AND name = '<column>';" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

`migrate.enabled: false` के साथ, ऐप पॉड शुरू होते समय इसे सिंक करते हैं: इसके बजाय `kubectl logs deploy/my-oneuptime-app --tail=2000` पढ़ें।
:::

### ऑडिट लॉग प्रविष्टियाँ जो सहेजी नहीं गईं

एक वर्कर हर ऑडिट लॉग प्रविष्टि को ClickHouse में सहेजता है, और जब ClickHouse उसे अस्वीकार करता है, तो लगभग एक दिन तक फिर से प्रयास करता है। निष्कर्ष बताता है कि कम से कम कितनी प्रविष्टियाँ अब भी सहेजी नहीं गई हैं: ऑडिट लॉग की क्यू उन्हें रखने वाले जॉब रखती है, नवीनतम 10,000 जॉब, जब तक कोई मास्टर एडमिन उनका फिर से प्रयास न करे या उन्हें छोड़ न दे, और प्रविष्टियाँ कहीं और सहेजी नहीं जातीं। पहले पता करें कि ClickHouse इंसर्ट क्यों अस्वीकार करता है, जैसे बिना जगह वाली डिस्क: [जब ClickHouse टेलीमेट्री अस्वीकार करता है](/docs/self-hosted/clickhouse-disk#जब-clickhouse-टेलीमेट्री-अस्वीकार-करता-है) देखें। जब वह उन्हें स्वीकार करने लगे, तो Admin Dashboard में **OneUptime स्वास्थ्य** के पहले पेज पर इस निष्कर्ष के नीचे **फिर से प्रयास करें** चुनें। **छोड़ें** उन्हें हमेशा के लिए हटा देता है। [जब ऑडिट लॉग प्रविष्टियाँ सहेजी नहीं जा सकीं](/docs/self-hosted/architecture#जब-ऑडिट-लॉग-प्रविष्टियाँ-सहेजी-नहीं-जा-सकीं) देखें।

:::tabs
@tab Docker Compose
`npm run doctor` बताता है कि कितनी प्रविष्टियाँ सहेजी नहीं गईं, जब तक वे सहेजी या छोड़ी न जाएँ:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` बताता है कि कितनी प्रविष्टियाँ सहेजी नहीं गईं, जब तक वे सहेजी या छोड़ी न जाएँ:

```bash
helm test my-oneuptime --logs
```
:::

## टेलीमेट्री और घड़ियाँ

### टेलीमेट्री अस्वीकार

OneUptime वह टेलीमेट्री अस्वीकार करता है जिसके साथ वह नहीं चल पाता, और भेजने वालों से बाद में फिर से प्रयास करने को कहता है। जब तक Valkey अपनी मेमोरी का `TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT` से ज़्यादा उपयोग कर रहा है, वह हर प्रोजेक्ट की टेलीमेट्री अस्वीकार करता है। जिस बफ़र में टेलीमेट्री ClickHouse की प्रतीक्षा करती है, उसकी अपनी सीमाएँ हैं: [टेलीमेट्री बफ़र लगभग भरा](#टेलीमेट्री-बफ़र-लगभग-भरा) देखें। दोनों ही स्थितियों में मॉनिटर जाँच करते रहते हैं।

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO memory' | grep -E 'used_memory_human|maxmemory_human'
npm run logs -- app
```

हर प्रोजेक्ट के लिए: `config.env` में `VALKEY_MAX_MEMORY` से Valkey को ज़्यादा मेमोरी दें। OneUptime वहाँ न टेलीमेट्री रखता है और न बैकग्राउंड जॉब, इसलिए पता करें कि उसे क्या भर रहा है, जैसे उसी Valkey का इस्तेमाल करने वाला कोई और प्रोग्राम। एक प्रोजेक्ट के लिए: उसके **इंजेशन बजट** पेज पर उसके बजट सेट करें। फिर `npm start` चलाएँ।
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO memory | grep -E 'used_memory_human|maxmemory_human'
kubectl logs deploy/my-oneuptime-app --tail=200
```

हर प्रोजेक्ट के लिए: `valkey.master.resources.limits.memory` बढ़ाएँ। OneUptime वहाँ न टेलीमेट्री रखता है और न बैकग्राउंड जॉब, इसलिए पता करें कि उसे क्या भर रहा है, जैसे उसी Valkey का इस्तेमाल करने वाला कोई और प्रोग्राम। एक प्रोजेक्ट के लिए: उसके **इंजेशन बजट** पेज पर उसके बजट सेट करें। फिर `helm upgrade` चलाएँ।
:::

### टेलीमेट्री बफ़र लगभग भरा

टेलीमेट्री लेने वाली OneUptime की हर प्रोसेस उसे अपनी डिस्क पर एक बफ़र में तब तक रखती है जब तक ClickHouse उसे संग्रहित न कर ले। जब ClickHouse टेलीमेट्री को उसके आने की रफ़्तार से धीमे संग्रहित करता है, तो बफ़र भरता जाता है: 85% से प्रोसेस हर प्रोजेक्ट की टेलीमेट्री अस्वीकार करती है जब तक बफ़र फिर से 68% से नीचे न आ जाए, और आधा भरने पर वह उस प्रोजेक्ट की टेलीमेट्री अस्वीकार करती है जिसका बफ़र में आधा या उससे ज़्यादा हिस्सा हो। भेजने वालों से बाद में फिर से प्रयास करने को कहा जाता है। दोनों ही स्थितियों में मॉनिटर जाँच करते रहते हैं।

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -i "wal drain"
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

पहले वह ठीक करें जो ClickHouse को धीमा कर रहा है: [ClickHouse इंसर्ट बैकप्रेशर](#clickhouse-इंसर्ट-बैकप्रेशर) और [ClickHouse डिस्क](#clickhouse-डिस्क) बताते हैं कि कैसे। बफ़र का ज़्यादातर हिस्सा रखने वाले प्रोजेक्ट के लिए: उसके **इंजेशन बजट** पेज पर उसके बजट सेट करें। ClickHouse के पकड़ लेने तक बफ़र को ज़्यादा रखने देने के लिए, `config.env` में `TELEMETRY_FANIN_MAX_PENDING_BYTES` बढ़ाएँ: बफ़र डिस्क पर इसके चार गुना तक बढ़ सकता है। फिर `npm start` चलाएँ।
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -i "wal drain"
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

पहले वह ठीक करें जो ClickHouse को धीमा कर रहा है: [ClickHouse इंसर्ट बैकप्रेशर](#clickhouse-इंसर्ट-बैकप्रेशर) और [ClickHouse डिस्क](#clickhouse-डिस्क) बताते हैं कि कैसे। बफ़र का ज़्यादातर हिस्सा रखने वाले प्रोजेक्ट के लिए: उसके **इंजेशन बजट** पेज पर उसके बजट सेट करें। हर ऐप पॉड का अपना बफ़र होता है: ClickHouse के पकड़ लेने तक उसे ज़्यादा रखने देने के लिए, `app.telemetryFanInMaxPendingBytes` बढ़ाएँ; बफ़र पॉड की डिस्क पर इसके चार गुना तक बढ़ सकता है। फिर `helm upgrade` चलाएँ।
:::

### घड़ियाँ मेल नहीं खातीं

OneUptime के ऐप की घड़ी और किसी डेटास्टोर की घड़ी में अंतर है। OneUptime दोनों के लिखे समय की तुलना करता है, इसलिए मॉनिटर और प्रोब देर से या ऑफ़लाइन दिख सकते हैं, और चार्ट से डेटा छूट सकता है। जहाँ भी घड़ी गलत हो, वहाँ chrony या systemd-timesyncd से समय सिंक चालू करें।

:::tabs
@tab Docker Compose
कंटेनर होस्ट की घड़ी का उपयोग करते हैं। इसे सर्वर पर जाँचें, और अगर डेटास्टोर कहीं और चलता है तो उसके होस्ट पर भी:

```bash
timedatectl status
```

`System clock synchronized: no`: समय सिंक चालू करें, उदाहरण के लिए `sudo timedatectl set-ntp true`।
@tab Kubernetes
पॉड अपने नोड की घड़ी का उपयोग करते हैं। ऐप की और हर डेटास्टोर की घड़ी की तुलना अपनी घड़ी से करें:

```bash
date -u
kubectl exec deploy/my-oneuptime-app -- oneuptime in-container date
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- date -u
kubectl exec my-oneuptime-clickhouse-shard0-0 -c clickhouse -- date -u
kubectl exec my-oneuptime-valkey-0 -c valkey -- date -u
```

जिस भी नोड की घड़ी गलत है, उस पर समय सिंक चालू करें, और अगर डेटास्टोर क्लस्टर के बाहर चलता है तो उसके होस्ट पर भी।
:::

## प्रोब

### प्रोब बैचिंग

एक प्रोब कई मॉनिटरिंग वर्कर चलाता है जिनमें से हर एक एक बार में कुछ ही मॉनिटर लाता है, इसलिए वह PostgreSQL से ज़रूरत से कहीं ज़्यादा बार काम माँगता है। कम वर्कर, जिनमें से हर एक ज़्यादा मॉनिटर लाए, कम क्वेरी से उतने ही मॉनिटर जाँचते हैं।

:::tabs
@tab Docker Compose
`config.env` OneUptime के चलाए दो प्रोब सेट करता है: `GLOBAL_PROBE_1_MONITOR_FETCH_LIMIT` बढ़ाएँ (उदाहरण के लिए `50` तक) और `GLOBAL_PROBE_1_MONITORING_WORKERS` घटाएँ, और `GLOBAL_PROBE_2_` के लिए भी यही करें। फिर `npm start` चलाएँ। आपका खुद चलाया प्रोब `PROBE_MONITOR_FETCH_LIMIT` और `PROBE_MONITORING_WORKERS` लेता है।
@tab Kubernetes
अपनी Helm values में `probes.<name>.monitorFetchLimit` बढ़ाएँ (उदाहरण के लिए `50` तक) और `probes.<name>.monitoringWorkers` घटाएँ, फिर `helm upgrade` चलाएँ। आपका खुद चलाया प्रोब `PROBE_MONITOR_FETCH_LIMIT` और `PROBE_MONITORING_WORKERS` लेता है।
:::

### प्रोब ICMP पिंग

प्रोब नेटिव ICMP पिंग नहीं भेज सकता, इसलिए पिंग मॉनिटर दूसरे तरीके पर लौट जाते हैं या विफल होते हैं। प्रोब को `NET_RAW` क्षमता चाहिए, या ऐसा `net.ipv4.ping_group_range` जिसमें उसका उपयोगकर्ता शामिल हो।

[प्रोब को Ping करने के लिए क्या चाहिए](/docs/probe/custom-probe#प्रोब-को-ping-करने-के-लिए-क्या-चाहिए) देखें।

:::tabs
@tab Docker Compose
```bash
npm run logs -- probe-1
```

OneUptime के प्रोब `probe-1` और `probe-2` को `NET_RAW` दी जाती है। अगर निष्कर्ष में `no-new-privileges` का नाम है, तो आपकी Compose फ़ाइलें प्रोब की इमेज से पुरानी हैं: `npm run update` चलाएँ, जो दोनों को एक ही रिलीज़ पर लाता है। आपका खुद चलाया प्रोब: उसके `docker run` में `--cap-add NET_RAW` जोड़ें, या उसकी Compose सेवा में `cap_add: [NET_RAW]` जोड़ें।
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

चार्ट अपने प्रोब के पॉड के लिए sysctl `net.ipv4.ping_group_range` को `0 2147483647` पर सेट करता है, ताकि वे `NET_RAW` क्षमता के बिना पिंग करें। अगर कोई प्रोब फिर भी पिंग नहीं कर पाता, तो अपनी Helm values में यह sysctl `probes.<name>.podSecurityContext.sysctls` में जोड़ें: वहाँ सेट की गई सूची चार्ट की सूची की जगह लेती है।
:::

### प्रोब सिंथेटिक ब्राउज़र

प्रोब सिंथेटिक ब्राउज़र जाँचें नहीं चला सकता, क्योंकि कोई `browser-runner` उसे जवाब नहीं देता। ब्राउज़र प्रोब के साथ वाले दूसरे कंटेनर में चलते हैं। निष्कर्ष बताता है कि प्रोब को क्या मिला, और जिस सिंथेटिक मॉनिटर की जाँच कोई और प्रोब नहीं करता, उसकी जाँच जवाब मिलने तक नहीं होती।

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs -- browser-runner
```

`npm start`, `probe-1` के साथ `browser-runner` शुरू करता है: जब सूची में वह न हो, तो इसे चलाएँ। जब उसका लॉग कहे कि पोर्ट 4100 इस्तेमाल में है, तो `config.env` में `GLOBAL_PROBE_1_BROWSER_RUNNER_PORT` को किसी खाली पोर्ट पर सेट करें, फिर `npm start` चलाएँ। जो प्रोब आप खुद चलाते हैं, या `probe-2`, उसे अपना अलग चाहिए: [सिंथेटिक मॉनिटर चलाएँ](/docs/probe/custom-probe#सिंथेटिक-मॉनिटर-चलाएँ) देखें।
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one -c browser-runner --tail=200
```

चार्ट हर प्रोब के pod में `browser-runner` चलाता है। जब pod में यह कंटेनर न हो, तो आपकी Helm values में `probes.<name>.browserRunner.enabled` `false` है: इसे `true` पर सेट करें, फिर `helm upgrade` चलाएँ। जो प्रोब आप खुद चलाते हैं, उसे अपना अलग चाहिए: [सिंथेटिक मॉनिटर चलाएँ](/docs/probe/custom-probe#सिंथेटिक-मॉनिटर-चलाएँ) देखें।
:::

18.8 से पुराना प्रोब ब्राउज़र ख़ुद चलाता है। उसे अपडेट करें, या उसे Chromium और कम से कम 512 MiB का `/dev/shm` दें।

### प्रोब रेप्लिका स्वास्थ्य

किसी प्रोब की कॉपियाँ समस्या में हैं, इसलिए उनके मॉनिटर देर से जाँचे जाते हैं या बिल्कुल नहीं। हर तरह की समस्या अपना अलग निष्कर्ष है: वह कॉपियों के होस्टनाम बताता है, और उस तरह के लिए एक सेटिंग। OneUptime स्वास्थ्य के **ग्लोबल प्रोब** पेज पर **प्रोब रेप्लिका** के अंतर्गत, हर कनेक्टेड प्रोब की हर कॉपी उसके होस्टनाम, उसके संस्करण, उसने पिछली बार कब रिपोर्ट किया और उसमें क्या गड़बड़ है, के साथ दिखाई जाती है।

- **छोड़े गए परिणाम**: प्रोब जाँच के परिणाम OneUptime को नहीं सौंप सका। OneUptime फिर से शुरू हो रहा था या पहुँच से बाहर था, या उसकी क्यू भरी होने पर उसने व्यस्त होने का जवाब दिया, और प्रोब का लॉग बताता है कि कौन-सा। प्रोब की कोई सेटिंग उन्हें वापस नहीं लाती: उसे ठीक करें, फिर प्रोब को फिर से शुरू करें, क्योंकि गिनती उसके शुरू होने के समय से चलती है।
- **सिंथेटिक जाँचें इंतज़ार में**: उसके पास जितनी सिंथेटिक जाँचें वह एक साथ चलाता है, उससे ज़्यादा हैं। उसे ज़्यादा चलाने दें, और उनके लिए मेमोरी दें: हर एक के लिए 1.5 GiB तक।
- **डिवाइस पोल इंतज़ार में**: वह एक साथ उतने नेटवर्क डिवाइस पोल करता है जितनों की उसे अनुमति है। उसे ज़्यादा पोल करने दें, और उसके अनुसार CPU दें।
- **CPU की कमी**: वह अटकता है, इसलिए उसकी जाँचें टाइम आउट हो सकती हैं और उनके मॉनिटर डाउन लग सकते हैं। उसे ज़्यादा CPU दें।

:::tabs
@tab Docker Compose
```bash
npm run logs -- probe-1
docker stats --no-stream
```

`probe-1` के लिए ये `config.env` में सेट करें, या `probe-2` के लिए `GLOBAL_PROBE_2_` के साथ यही, फिर `npm start` चलाएँ:

- सिंथेटिक जाँचें इंतज़ार में: `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY` बढ़ाएँ। इसके सेट होने पर `npm start` प्रोब पर कोई मेमोरी सीमा नहीं लगाता, इसलिए सर्वर में उतनी मेमोरी होनी चाहिए।
- डिवाइस पोल इंतज़ार में: `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY` बढ़ाएँ।
- CPU की कमी: प्रोब की कोई CPU सेटिंग नहीं है। सर्वर को ज़्यादा CPU दें, या `GLOBAL_PROBE_1_MONITORING_WORKERS` घटाएँ।
@tab Kubernetes
```bash
kubectl top pods -l app=my-oneuptime-probe-one
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

ये अपनी Helm values में सेट करें, फिर `helm upgrade` चलाएँ:

- सिंथेटिक जाँचें इंतज़ार में: `probes.<name>.syntheticMonitorMaxConcurrency` बढ़ाएँ, और उसके अनुसार `probes.<name>.browserRunner.resources.limits.memory`, हर एक के लिए लगभग 1.5 GiB। प्रोब एक साथ उतनी जाँचें चलाता है जितनी उसकी मेमोरी सीमा में आती हैं, 4 तक: जब तक सीमा उसे कम पर रोकती है, सीमा बढ़ाएँ।
- डिवाइस पोल इंतज़ार में: `probes.<name>.networkDevicePollConcurrency` बढ़ाएँ।
- CPU की कमी: `probes.<name>.resources.requests.cpu` बढ़ाएँ, और अगर उसकी CPU सीमा है तो उसके साथ उसे भी।
:::

आपका खुद चलाया प्रोब `PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY`, `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` और `PROBE_MONITORING_WORKERS` लेता है।

### प्रोब घड़ी

चेक इन करते समय एक ग्लोबल प्रोब की घड़ी OneUptime की घड़ी से 30 सेकंड से ज़्यादा अलग थी, उतनी जितनी निष्कर्ष बताता है। जो मॉनिटर वन-टाइम कोड से साइन इन करते हैं, उनके लिए वह जो कोड बनाता है वे विफल हो सकते हैं, और वह अपनी जाँचों पर जो समय लगाता है, वह भी उतना ही गलत होता है। पाँच मिनट के बाद यह ठीक करने वाला निष्कर्ष है। जहाँ प्रोब चलता है, वहाँ chrony या systemd-timesyncd से समय सिंक चालू करें।

:::tabs
@tab Docker Compose
OneUptime के प्रोब `probe-1` और `probe-2` सर्वर की घड़ी का उपयोग करते हैं। इसे जाँचें:

```bash
timedatectl status
```

`System clock synchronized: no`: समय सिंक चालू करें, उदाहरण के लिए `sudo timedatectl set-ntp true`।
@tab Kubernetes
प्रोब के पॉड अपने नोड की घड़ी का उपयोग करते हैं। प्रोब की घड़ी की तुलना ऐप की घड़ी से करें:

```bash
kubectl exec deploy/my-oneuptime-probe-one -- oneuptime in-container date
kubectl exec deploy/my-oneuptime-app -- oneuptime in-container date
```

जिस नोड की घड़ी गलत है, उस पर समय सिंक चालू करें।
:::

### प्रोब इंटरनेट पहुँच

एक ग्लोबल प्रोब इंटरनेट तक पहुँचा और फिर उसकी पहुँच टूट गई। शुरू होने पर, और हर दस मिनट में, वह अपनी प्रॉक्सी सेटिंग्स के ज़रिए HTTPS पर जानी-मानी साइटों से संपर्क करता है, और निष्कर्ष में बताए समय से वह उनमें से किसी तक नहीं पहुँचा है। जब तक वह उन तक फिर से नहीं पहुँचता, वह सार्वजनिक पतों की अपनी विफल जाँचों के परिणाम रोके रखता है, ताकि उनके मॉनिटर हर एक के लिए घटना खोलने के बजाय अपनी स्थिति बनाए रखें, और वह निजी पतों की अपनी जाँचें अब भी रिपोर्ट करता है। **मॉनिटर का परीक्षण करें** का रन कभी रोका नहीं जाता। प्रोब का इंटरनेट तक जाने का रास्ता फिर से बहाल करें: उसके फ़ायरवॉल नियम, उसकी प्रॉक्सी (`HTTP_PROXY`, `HTTPS_PROXY`), उसका DNS रिज़ॉल्वर और उसका NAT गेटवे। जो प्रोब शुरू होने के बाद से इन साइटों तक नहीं पहुँचा है, उसे एयर-गैप्ड माना जाता है, और वह अपनी विफल जाँचें पहले की तरह रिपोर्ट करता है। आपका खुद चलाया प्रोब `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false` के साथ उन सभी को रिपोर्ट करता है।

अगर ग्लोबल प्रोब के ऑफ़लाइन रहते किसी सार्वजनिक पते की हर विफल जाँच को रोकने के बजाय रिपोर्ट करना हो, तो Docker Compose पर `config.env` में `GLOBAL_PROBE_1_HOLD_RESULTS_WHEN_OFFLINE=false` सेट करें (`probe-2` के लिए `GLOBAL_PROBE_2_HOLD_RESULTS_WHEN_OFFLINE`) और `npm start` चलाएँ, या Kubernetes पर अपनी Helm values में `probes.<name>.holdResultsWhenOffline: false` सेट करें और `helm upgrade` चलाएँ। जिस नेटवर्क को जानबूझकर इंटरनेट से अलग रखा गया है, उसमें इन्हीं जगहों पर `GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false` या `probes.<name>.internetAccessCheckEnabled: false` से यह जाँच ही बंद कर दें: तब प्रोब इनमें से किसी साइट से नहीं पूछता, और यह निष्कर्ष उसके लिए नहीं दिखता।

प्रोब का लॉग बताता है कि उसकी पहुँच कब टूटी, क्यों, और वह फिर से इंटरनेट तक कब पहुँचा:

:::tabs
@tab Docker Compose
```bash
npm run logs -- probe-1 | grep -i internet
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=500 | grep -i internet
```
:::

### प्रोब सहमति

पिछले 10 मिनट में, एक ग्लोबल प्रोब उन मॉनिटर की ज़्यादातर जाँचों में विफल रहा जिन्हें दूसरे प्रोब ने अप देखा, इसलिए मॉनिटर से ज़्यादा, इस प्रोब से उन मॉनिटर तक का रास्ता गड़बड़ होने की संभावना है। केवल वे मॉनिटर गिने जाते हैं जिन्हें दो या ज़्यादा प्रोब जाँचते हैं। यह प्रोब जिन तक पहुँच सकता है, उसकी तुलना दूसरे प्रोब की पहुँच से करें: उसके फ़ायरवॉल नियम, प्रॉक्सी, DNS रिज़ॉल्वर और उन मॉनिटर के पतों तक के रूट। उसका लॉग बताता है कि हर जाँच क्यों विफल हुई:

:::tabs
@tab Docker Compose
```bash
npm run logs -- probe-1
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```
:::

### एक ग्लोबल प्रोब ने रिपोर्ट करना बंद कर दिया

एक ग्लोबल प्रोब ने निष्कर्ष में बताए समय से रिपोर्ट नहीं किया है, जबकि दूसरा ग्लोबल प्रोब अब भी रिपोर्ट करता है। उसके मॉनिटर केवल उनके दूसरे प्रोब से जाँचे जाते हैं, और जिस मॉनिटर को कोई दूसरा प्रोब नहीं जाँचता, वह बिल्कुल नहीं जाँचा जाता: निष्कर्ष बताता है कि हर तरह के कितने हैं। आम कारण: उसका कंटेनर या पॉड रुक गया है या बार-बार फिर से शुरू होता है, वह OneUptime के पते तक नहीं पहुँच सकता, या सर्वर अब उसकी कुंजी नहीं पहचानता। अगर आप उसे अब नहीं चलाते, तो **सेटिंग्स > वैश्विक प्रोब** के अंतर्गत **मॉनिटर स्थानांतरित करें** से उसके मॉनिटर किसी दूसरे ग्लोबल प्रोब पर ले जाएँ, फिर उसे वहीं हटा दें।

:::tabs
@tab Docker Compose
देखें कि वह चल रहा है या नहीं, और पढ़ें कि वह क्यों रुका:

```bash
npm run ps
npm run logs -- probe-1
```

फिर उसे दोबारा शुरू करने के लिए `npm start` चलाएँ। दूसरे प्रोब के लिए `probe-2` का उपयोग करें।
@tab Kubernetes
देखें कि वह चल रहा है या नहीं, और पढ़ें कि वह क्यों रुका:

```bash
kubectl get pods | grep probe
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

फिर उसे `kubectl rollout restart deploy/my-oneuptime-probe-one` से दोबारा शुरू करें। Helm values के `probes` का हर प्रोब `my-oneuptime-probe-<key>` के रूप में चलता है।
:::

## पता और प्रमाणपत्र

Admin Dashboard में **OneUptime स्वास्थ्य** के नीचे **नेटवर्क और डोमेन** एक ही पेज पर दिखाता है कि यह सेक्शन क्या जाँचता है, विफल होने वाली हर चीज़ के सुधार के साथ: आपका पता, वैसे खोला गया जैसे विज़िटर उसे खोलते हैं (उसका नाम, वह होस्ट नाम और HTTPS जिसके साथ वह OneUptime तक पहुँचता है, WebSockets, 50 MB के अनुरोध, gRPC पर OTLP, HSTS और लोगों को मिलने वाला प्रमाणपत्र), OneUptime विज़िटर के पतों में फ़र्क कैसे करता है, प्रोजेक्ट्स के कितने कस्टम डोमेन हैं, उनके कितने प्रमाणपत्र नवीनीकृत नहीं हो पाते या समाप्त हो रहे हैं, और क्यों, और सर्वर के बाहर की हर सेवा जिसे उसकी सेटिंग्स इस्तेमाल करती हैं, सीधे या आपकी आउटबाउंड प्रॉक्सी से होकर। यह केवल उन्हीं होस्ट से पूछता है जिनके नाम आपकी सेटिंग्स देती हैं। यह कस्टम डोमेन केवल गिनता है, किसी का नाम नहीं लेता: हर डोमेन अपने प्रोजेक्ट का है, जिसका **सेटअप स्वास्थ्य** बताता है कि उसमें क्या समस्या है। पेज खोलने पर दिखता है कि जाँचों को पिछली बार क्या मिला, और अगर पिछले एक दिन में कोई जाँच नहीं चली तो वह उन्हें चलाता है; **फिर से चलाएँ** उन्हें अभी चलाता है। **सपोर्ट के लिए कॉपी करें** यह सब कॉपी करता है, और सपोर्ट बंडल यही `networkAndDomains` में रखता है।

### साझा आगंतुक पता

कई लोगों ने एक ही निजी नेटवर्क पते से साइन इन किया। OneUptime किसी आगंतुक को उसके पते से गिनता है, इसलिए वह उन्हें एक ही गिनता है: एक व्यक्ति के विफल साइन-इन बाकी लोगों को लॉक आउट कर सकते हैं। आमतौर पर OneUptime के सामने की कोई चीज़ हर आगंतुक को अपने ही एक पते से उस तक पहुँचाती है। अगर ये लोग एक ही कंप्यूटर या एक ही VPN साझा करते हैं, तो कुछ बदलने की ज़रूरत नहीं है।

आपकी अपनी प्रॉक्सी हर आगंतुक का पता आगे भेज सकती है, लेकिन OneUptime उस पर तभी भरोसा कर सकता है जब प्रॉक्सी ही अंदर आने का एकमात्र रास्ता हो: जो कोई प्रॉक्सी को दरकिनार करके OneUptime तक पहुँचता है, वह खुद चुनता है कि OneUptime कौन-सा पता देखे। इसलिए पहले प्रॉक्सी को अंदर आने का एकमात्र रास्ता बनाएँ, फिर उसे गिनें।

:::tabs
@tab Docker Compose
आपकी अपनी प्रॉक्सी न होने पर, यह Docker है: IPv6 से आने वाले हर व्यक्ति को वह एक ही पते से OneUptime तक पहुँचाता है। OneUptime के नेटवर्क के लिए IPv6 चालू करें, जैसा [विज़िटर के पते](/docs/installation/docker-compose#विज़िटर-के-पते) दिखाता है।

इसी सर्वर पर आपकी अपनी प्रॉक्सी के पीछे, OneUptime के पोर्ट केवल लूपबैक पते पर प्रकाशित करें, ताकि आगंतुक उस तक केवल प्रॉक्सी के ज़रिए पहुँचें। फिर प्रॉक्सी को गिनें:

```ini title="config.env"
ONEUPTIME_HTTP_PORT=127.0.0.1:8080
STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443
TRUSTED_PROXY_HOPS=2
```

`TRUSTED_PROXY_HOPS=2` आपकी प्रॉक्सी और OneUptime के ingress को गिनता है: `X-Forwarded-For` में जोड़ने वाली हर अगली प्रॉक्सी के लिए, जैसे कोई CDN, एक जोड़ें। फिर `npm start` चलाएँ। प्रॉक्सी किसी दूसरी मशीन पर हो, तो अपने फ़ायरवॉल से पोर्ट 80 और 443 तक केवल प्रॉक्सी को पहुँचने दें। [अपनी ख़ुद की रिवर्स प्रॉक्सी इस्तेमाल करें](/docs/installation/docker-compose#अपनी-ख़ुद-की-रिवर्स-प्रॉक्सी-इस्तेमाल-करें) में हर चरण है। जो लोड बैलेंसर हर कनेक्शन ख़ुद खत्म करता है, जैसे DigitalOcean या Hetzner का, वह कोई `X-Forwarded-For` नहीं जोड़ता: उससे PROXY प्रोटोकॉल भिजवाएँ, और `INGRESS_PROXY_PROTOCOL=true` सेट करें और उसके पते `INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES` में दें, जैसा [PROXY प्रोटोकॉल भेजने वाले लोड बैलेंसर के पीछे](/docs/installation/docker-compose#proxy-प्रोटोकॉल-भेजने-वाले-लोड-बैलेंसर-के-पीछे) दिखाता है।
@tab Kubernetes
जब चार्ट की गेटवे Service `LoadBalancer` या `NodePort` हो, तो गेटवे तक के रास्ते में हर आगंतुक का पता बनाए रखें। इसे अपनी Helm values में सेट करें, फिर `helm upgrade` चलाएँ:

```yaml title="values.yaml"
nginx:
  service:
    externalTrafficPolicy: Local
```

अपने खुद के इनग्रेस कंट्रोलर (`ingress.enabled`) के पीछे, इसके बजाय कंट्रोलर की अपनी Service पर `externalTrafficPolicy: Local` सेट करें। चार्ट गेटवे की Service को आंतरिक बना देता है, ताकि कंट्रोलर ही अंदर आने का एकमात्र रास्ता हो, और कंट्रोलर की क्लास के लिए `trustedProxyHops` सेट करता है।

जो लोड बैलेंसर कनेक्शन ख़ुद खत्म करता है, जैसे AWS Classic Load Balancer, वह नीति चाहे जो हो, अपना ही पता दिखाता है: उससे PROXY प्रोटोकॉल भिजवाएँ, और `nginx.proxyProtocol.enabled: true` सेट करें और उसके पते `nginx.proxyProtocol.trustedAddresses` में दें, जैसा चार्ट की गाइड का [Behind a load balancer that sends the PROXY protocol](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#behind-a-load-balancer-that-sends-the-proxy-protocol) दिखाता है; या आगे PROXY प्रोटोकॉल पढ़ने वाला कोई इनग्रेस कंट्रोलर लगाएँ, और लोगों को चार्ट के Ingress से अंदर लाएँ। साझा पते की भरपाई के लिए `trustedProxyHops` न बढ़ाएँ: विज़िटर जिन प्रॉक्सी से सच में गुज़रता है, उनसे आगे वह ऐसी प्रविष्टि पढ़ता है जिसे विज़िटर ख़ुद लिखता है।
:::

### लाइव अपडेट

पेज `/realtime/socket` से एक कनेक्शन के ज़रिए अपने आप अपडेट होते हैं। OneUptime के आगे की जो प्रॉक्सी `Upgrade` और `Connection` हेडर आगे नहीं भेजती, वह WebSockets रोक देती है; जो खुले रहने वाले कनेक्शन बंद कर देती है, वह उन्हें काट देती है; जो किसी पेज के लॉन्ग-पोलिंग अनुरोध अलग-अलग ऐप सर्वर पर बाँट देती है, वह फ़ॉलबैक को तोड़ देती है। जब पूरे एक दिन के किसी भी कनेक्शन में WebSocket नहीं था, तो OneUptime बताता है कि उसके आगे की कोई प्रॉक्सी WebSockets रोकती है, उस प्रॉक्सी के सुधार के साथ जिसका नाम [पते की जाँच](#oneuptime-के-आगे-की-प्रॉक्सी) ने पिछली बार लिया; एक WebSocket कनेक्शन इसे हटा देता है।

:::tabs
@tab Docker Compose
आपकी प्रॉक्सी को `/realtime/socket` के लिए `Upgrade` और `Connection` हेडर आगे भेजने होंगे, और कनेक्शन एक मिनट से ज़्यादा समय तक खुले रखने होंगे। [प्रॉक्सी कॉन्फ़िगर करें](/docs/installation/docker-compose#प्रॉक्सी-कॉन्फ़िगर-करें) में Caddy, NGINX और Traefik की सेटिंग्स हैं।
@tab Kubernetes
OneUptime का गेटवे WebSockets आगे भेजता है। अपने खुद के इनग्रेस कंट्रोलर के पीछे, उसके रीड और सेंड टाइमआउट एक मिनट से ऊपर बढ़ाएँ, और उसे WebSockets आगे भेजने दें: [लाइव अपडेट ब्राउज़र तक नहीं पहुँचते](/docs/installation/kubernetes#लाइव-अपडेट-ब्राउज़र-तक-नहीं-पहुँचते) देखें।
:::

### OneUptime के आगे की प्रॉक्सी

`npm run doctor` और `diagnose.sh` OneUptime से वह पता खुलवाते हैं जिसे लोग खोलते हैं, उसके आगे जो कुछ भी हो उससे होकर, वैसे ही जैसे ब्राउज़र और एक्सपोर्टर खोलते हैं। जो भी चीज़ पार नहीं होती, वह एक निष्कर्ष है, जवाब देने वाली प्रॉक्सी में बदलने वाली पंक्ति के साथ:

- **होस्ट नाम।** OneUptime अपने पते, स्थिति पृष्ठों और कस्टम डोमेन में `Host` हेडर से फ़र्क करता है, इसलिए प्रॉक्सी को वही आगे भेजना होगा जो ब्राउज़र ने भेजा। Nginx: `proxy_set_header Host $host;`। Apache: `ProxyPreserveHost On`।
- **HTTPS।** TLS खत्म करने वाली प्रॉक्सी को `X-Forwarded-Proto: https` भेजना होगा, वरना OneUptime `http://` लिंक लिखता है और HTTPS पर साइन-इन कुकी नहीं रखता। Nginx: `proxy_set_header X-Forwarded-Proto $scheme;`।
- **WebSockets।** लाइव अपडेट `/realtime/` पर एक WebSocket खोलते हैं। उसके बिना पेज लॉन्ग-पोलिंग पर लौट आते हैं, जो धीमी है और जिसमें हर पेज के अनुरोधों का एक ही ऐप सर्वर तक पहुँचना ज़रूरी है। Nginx: `proxy_http_version 1.1;`, `proxy_set_header Upgrade $http_upgrade;` और `proxy_set_header Connection "upgrade";`। Cloudflare: **Network** के नीचे **WebSockets**।
- **50 MB के अनुरोध।** OneUptime 50 MB तक के अनुरोध लेता है: अटैचमेंट, प्रोब के स्क्रीनशॉट, टेलीमेट्री बैच। जब तक Nginx को कुछ और न बताया जाए, वह 1 MB से ज़्यादा अस्वीकार करता है: `client_max_body_size 50M;`। ingress-nginx: एनोटेशन `nginx.ingress.kubernetes.io/proxy-body-size: 50m`।
- **gRPC पर OTLP।** कुछ बदलने की ज़रूरत नहीं, जब तक एक्सपोर्टर इस पते पर gRPC से OTLP नहीं भेजते। तब प्रॉक्सी को HTTP/2 बोलना होगा और वैसे सेट होना होगा जैसा [अपनी प्रॉक्सी से होकर](/docs/installation/docker-compose#अपनी-प्रॉक्सी-से-होकर) बताता है।

OneUptime प्रॉक्सी को उसके जवाबों से पहचानता है: उसके `Server` और `Via` हेडर, और उसके त्रुटि पेज। Nginx, ingress-nginx, Apache, Caddy, Traefik, HAProxy, Cloudflare, और AWS और Google Cloud के लोड बैलेंसर, हर एक को अपनी अलग पंक्ति मिलती है; किसी और को आम प्रॉक्सी की पंक्तियाँ मिलती हैं। जाँच प्रॉक्सी से होकर लगभग 55 MB भेजती है, जिसमें से OneUptime कुछ नहीं रखता। सर्वर का अपना `HOST`, जैसे `localhost`, जाँचा नहीं जाता।

:::tabs
@tab Docker Compose
```bash
npm run doctor
```

निष्कर्ष जिस पंक्ति का नाम लेता है, उसे अपनी प्रॉक्सी में बदलें, प्रॉक्सी रीलोड करें, फिर `npm run doctor` दोबारा चलाएँ। [प्रॉक्सी कॉन्फ़िगर करें](/docs/installation/docker-compose#प्रॉक्सी-कॉन्फ़िगर-करें) में Caddy और Nginx के ऐसे कॉन्फ़िगरेशन हैं जो सब कुछ पार होने देते हैं। आपकी अपनी प्रॉक्सी न होने पर, OneUptime का ingress जवाब देता है, और सब कुछ पार होने देता है।
@tab Kubernetes
```bash
bash diagnose.sh
```

`diagnose.sh` जाँच को एक app पॉड से चलाता है, रिलीज़ के आगे जो कुछ भी हो उससे होकर: [अपने इंस्टॉलेशन की जाँच करें](/docs/installation/kubernetes#अपने-इंस्टॉलेशन-की-जाँच-करें) बताता है कि इसे कैसे पाएँ। चार्ट का गेटवे सब कुछ पार होने देता है, और `nginx` क्लास का इनग्रेस कंट्रोलर (`ingress.enabled`) भी, उन एनोटेशन के साथ जो चार्ट अपने Ingress पर सेट करता है। किसी दूसरी क्लास के लिए, उसके कंट्रोलर को जो चाहिए वह अपनी Helm values में `ingress.annotations` में जोड़ें, फिर `helm upgrade` और `diagnose.sh` दोबारा चलाएँ। क्लस्टर के आगे का लोड बैलेंसर या CDN उसके अपने कंसोल में सेट किया जाता है।
:::

### TLS प्रमाणपत्र

OneUptime के किसी डोमेन का प्रमाणपत्र समाप्त हो गया है, इसलिए ब्राउज़र उसे अस्वीकार करते हैं। Let's Encrypt से मिले प्रमाणपत्रों को OneUptime खुद नवीनीकृत करता है; जब नवीनीकरण विफल होता है, तो आम कारण होते हैं: ऐसा DNS रिकॉर्ड जो अब सर्वर की ओर इंगित नहीं करता, या पोर्ट 80 और 443 जिन तक Let's Encrypt नहीं पहुँच सकता।

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
echo | openssl s_client -connect <domain>:443 -servername <domain> 2>/dev/null | openssl x509 -noout -dates
```

डोमेन के DNS रिकॉर्ड को सर्वर की ओर इंगित करें, पोर्ट 80 और 443 इंटरनेट के लिए खोलें, फिर `npm start` चलाएँ।
@tab Kubernetes
```bash
kubectl describe certificate -A
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -A 5 CoreSSL
```

डोमेन के DNS रिकॉर्ड को क्लस्टर के लोड बैलेंसर की ओर इंगित करें, और Let's Encrypt को पोर्ट 80 और 443 तक पहुँचने दें। cert-manager के साथ, `kubectl describe certificate` बताता है कि वह नवीनीकृत क्यों नहीं हुआ।
:::

### कस्टम डोमेन के प्रमाणपत्र

OneUptime कुछ प्रोजेक्ट के कस्टम डोमेन के प्रमाणपत्र नवीनीकृत नहीं कर पा रहा है, और कारण इसी सर्वर पर है: पोर्ट 80 इंटरनेट के लिए बंद है, यह सर्वर Let's Encrypt तक नहीं पहुँच सकता, या इसका Let's Encrypt खाता किसी सीमा तक पहुँच गया है। यह निष्कर्ष तब दिखता है जब नवीनीकरण एक दिन से विफल हो रहे हों और किसी प्रमाणपत्र के तीन हफ़्ते से कम बचे हों, इसलिए ब्राउज़र के डोमेन को अस्वीकार करने से पहले समय रहता है। जो डोमेन अपने ही किसी कारण से विफल होता है, जैसे उसका DNS रिकॉर्ड, वह गिना नहीं जाता: उसके बजाय उसके प्रोजेक्ट स्वामियों को ईमेल भेजा जाता है।

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
```

सर्वर के फ़ायरवॉल में और अपने क्लाउड प्रदाता के यहाँ पोर्ट 80 इंटरनेट के लिए खोलें, और उसे OneUptime तक पहुँचने दें: सामने के प्रॉक्सी को `/.well-known/acme-challenge/` आगे भेजना होगा। सर्वर को HTTPS पर `acme-v02.api.letsencrypt.org` तक पहुँचने दें।
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -A 5 CoreSSL
```

Let's Encrypt को क्लस्टर के लोड बैलेंसर के पोर्ट 80 तक पहुँचने दें, और OneUptime के सामने का प्रॉक्सी `/.well-known/acme-challenge/` आगे भेजे। OneUptime के पॉड को HTTPS पर `acme-v02.api.letsencrypt.org` तक पहुँचने दें।
:::

कुछ भी पुनः आरंभ करने की ज़रूरत नहीं: OneUptime खुद फिर कोशिश करता है, पिछली कोशिश के ज़्यादा से ज़्यादा छह घंटे बाद। **नेटवर्क और डोमेन** उन कस्टम डोमेन को कारण के अनुसार गिनता है जो अब भी नवीनीकृत नहीं हो रहे।

### TLS प्रमाणपत्र सत्यापन

`NODE_TLS_REJECT_UNAUTHORIZED=0` OneUptime के हर HTTPS कनेक्शन के लिए प्रमाणपत्र की जाँच बंद कर देता है, इसलिए नेटवर्क पर कोई भी वह पढ़ और बदल सकता है जो वह भेजता है। इसके बजाय, एक सेटिंग से, उस प्रमाणपत्र प्राधिकरण पर भरोसा करें जिसे आपका नेटवर्क इस्तेमाल करता है: [अपने खुद के प्रमाणपत्र प्राधिकरण पर भरोसा करें](/docs/self-hosted/private-network-access#अपने-खुद-के-प्रमाणपत्र-प्राधिकरण-पर-भरोसा-करें) में हर चरण है।

:::tabs
@tab Docker Compose
जो `docker-compose.override.yml` `NODE_TLS_REJECT_UNAUTHORIZED` सेट करती है, उससे इसे हटाएँ: `config.env` इसे, और `NODE_EXTRA_CA_CERTS` को, किसी कंटेनर तक नहीं पहुँचाती। अपने प्रमाणपत्र प्राधिकरण का प्रमाणपत्र सर्वर पर एक PEM फ़ाइल में रखें, और `config.env` में `TRUSTED_CA_CERTIFICATES_FILE` से उसका नाम दें। फिर `npm start` चलाएँ।
@tab Kubernetes
`ssl.skipVerification` को `false` पर सेट करें, और किसी भी `extraEnv` से `NODE_TLS_REJECT_UNAUTHORIZED` हटाएँ। अपने प्रमाणपत्र प्राधिकरण का प्रमाणपत्र `ssl.trustedCaBundle` में दें, जो उसे OneUptime का कोड चलाने वाले हर पॉड में माउंट करता है। फिर `helm upgrade` चलाएँ।
:::

### आपका अपना प्रमाणपत्र प्राधिकरण

OneUptime सार्वजनिक प्रमाणपत्र प्राधिकरणों के अलावा, उसे दिए गए आपके अपने प्रमाणपत्र प्राधिकरणों पर भी भरोसा करता है: किसी SMTP रिले, SSO प्रदाता, वेबहुक, निगरानी की जा रही साइट या TLS की जाँच करने वाली प्रॉक्सी के लिए। निष्कर्ष बताता है कि उनकी फ़ाइल पढ़ी नहीं जा सकी या उसमें कोई प्रमाणपत्र नहीं है, इसलिए OneUptime उनके हस्ताक्षरित सर्वर अस्वीकार करता है, या यह कि उनमें से कोई जल्द समाप्त होने वाला है या समाप्त हो चुका है।

:::tabs
@tab Docker Compose
```bash
grep TRUSTED_CA_CERTIFICATES_FILE config.env
openssl crl2pkcs7 -nocrl -certfile <that file> | openssl pkcs7 -print_certs -text -noout | grep -E 'Subject:|Not After'
```

दूसरा कमांड उस फ़ाइल के प्रमाणपत्र सूचीबद्ध करता है जिसका नाम `TRUSTED_CA_CERTIFICATES_FILE` देता है: हर एक की समाप्ति, फिर उसका Subject। अपने प्रमाणपत्र प्राधिकरणों के प्रमाणपत्र, नवीनीकृत प्रमाणपत्रों समेत, उस फ़ाइल में PEM के रूप में रखें, और सभी को उसे पढ़ने दें (`chmod 644`)। फिर OneUptime रीस्टार्ट करें: `npm stop`, फिर `npm start`। `npm run doctor` भी फ़ाइल की जाँच करता है।
@tab Kubernetes
```bash
helm get values my-oneuptime --all | grep -A 4 trustedCaBundle
kubectl get configmap <its existingConfigMap> -o jsonpath='{.data.ca\.crt}' > ca.pem
openssl crl2pkcs7 -nocrl -certfile ca.pem | openssl pkcs7 -print_certs -text -noout | grep -E 'Subject:|Not After'
```

आखिरी कमांड बंडल के प्रमाणपत्र सूचीबद्ध करता है: हर एक की समाप्ति, फिर उसका Subject; `ssl.trustedCaBundle.pem` के साथ, उन्हें ख़ुद `ca.pem` में रखें; `ca.crt` के अलावा किसी कुंजी के साथ, `ca\.crt` की जगह उसका नाम दें। अपने प्रमाणपत्र प्राधिकरणों के प्रमाणपत्र, नवीनीकृत प्रमाणपत्रों समेत, बंडल में PEM के रूप में रखें। फिर `helm upgrade` चलाएँ, और जब बंडल आपका अपना ConfigMap या Secret हो, तो OneUptime के पॉड रीस्टार्ट करें: वे शुरू होते समय उसे पढ़ते हैं।
:::

[अपने खुद के प्रमाणपत्र प्राधिकरण पर भरोसा करें](/docs/self-hosted/private-network-access#अपने-खुद-के-प्रमाणपत्र-प्राधिकरण-पर-भरोसा-करें) में हर चरण है।

## सेटिंग्स, लाइसेंस और संदेश

### पर्यावरण कॉन्फ़िगरेशन

शुरू होते समय OneUptime ने जो सेटिंग पढ़ी, उसका मान ऐसा है जिसका वह उपयोग नहीं कर सकता, इसलिए वह डिफ़ॉल्ट पर लौट गया। निष्कर्ष हर सेटिंग का नाम बताता है।

:::tabs
@tab Docker Compose
```bash
grep -n -E '^(<SETTING>)=' config.env
npm run doctor
```

`config.env` में मान ठीक करें: जहाँ संख्या अपेक्षित है वहाँ संख्या, और स्विच के लिए `true` या `false`। फिर `npm start` चलाएँ।
@tab Kubernetes
```bash
kubectl get deploy my-oneuptime-app -o yaml | grep -A 1 '<SETTING>'
```

अपनी Helm values में मान ठीक करें, फिर `helm upgrade` चलाएँ।
:::

### स्टार्टअप माइग्रेशन

हर बार OneUptime के शुरू होने पर, और Kubernetes पर हर migrate Job में, उसके स्टार्टअप माइग्रेशन वह लागू करते हैं जो पर्यावरण सेट करता है, जैसे `GLOBAL_LLM_PROVIDER_*` का LLM प्रदाता। जो माइग्रेशन विफल होता है, उसे छोड़ दिया जाता है ताकि OneUptime फिर भी शुरू हो, और वह जो लागू करता है, वह लागू नहीं हुआ। OneUptime स्वास्थ्य के **माइग्रेशन** पेज पर और लॉग में उसकी त्रुटि बताती है कि क्या ठीक करना है, अक्सर कोई सेटिंग। माइग्रेशन बिना विफल हुए चलते ही निष्कर्ष हट जाता है।

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -A 5 "Startup Migration Failed"
```

`config.env` में सेटिंग ठीक करें, फिर `npm start` चलाएँ: OneUptime शुरू होते समय अपने स्टार्टअप माइग्रेशन चलाता है।
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep -A 5 "Startup Migration Failed"
kubectl rollout restart deployment/my-oneuptime-app
```

अपनी Helm values में मान ठीक करें और `helm upgrade` चलाएँ, या, जब कोई मान नहीं बदलता, तो ऐप पॉड को फिर से शुरू करें: हर पॉड शुरू होते समय स्टार्टअप माइग्रेशन चलाता है।
:::

### मास्टर एडमिन के लिए दो-कारक प्रमाणीकरण

मास्टर एडमिन इस सर्वर की हर सेटिंग बदल सकता है और हर प्रोजेक्ट व उपयोगकर्ता को प्रबंधित कर सकता है, इसलिए चुराया गया पासवर्ड ही इस पर कब्ज़ा करने के लिए काफ़ी होगा। निष्कर्ष हर उस मास्टर एडमिन का नाम बताता है जिसके खाते में केवल पासवर्ड से साइन इन हो जाता है। उनमें से हर एक Dashboard में अपनी प्रोफ़ाइल पर दो-कारक प्रमाणीकरण चालू करता है, जैसा [दो-कारक प्रमाणीकरण चालू करें](/docs/introduction/your-account#दो-कारक-प्रमाणीकरण-चालू-करें) दिखाता है। या **Admin Dashboard > सेटिंग्स > प्रमाणीकरण** में **हर मास्टर एडमिन के लिए दो-कारक प्रमाणीकरण अनिवार्य करें** चालू करें: तब उनमें से हर एक अगली बार साइन इन करते समय एक ऑथेंटिकेटर ऐप या सुरक्षा कुंजी सेट करता है। जब तक सभी ऐसा नहीं कर लेते, निष्कर्ष किसी का नाम नहीं बताता: वह बताता है कि कितने बाकी हैं, और आपको कुछ नहीं करना है। जिन मास्टर एडमिन के खाते सिंगल साइन-ऑन ने बनाए, उन्हें छोड़ दिया जाता है: उनका पहचान प्रदाता दूसरा कारक माँगता है।

:::tabs
@tab Docker Compose
`npm run doctor` उन मास्टर एडमिन के नाम बताता है जिनके खाते में अब भी केवल पासवर्ड से साइन इन हो जाता है। जब वे दो-कारक प्रमाणीकरण चालू कर लें, तो इसे फिर से चलाएँ:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` उन मास्टर एडमिन के नाम बताता है जिनके खाते में अब भी केवल पासवर्ड से साइन इन हो जाता है। जब वे दो-कारक प्रमाणीकरण चालू कर लें, तो इसे फिर से चलाएँ:

```bash
helm test my-oneuptime --logs
```
:::

### Enterprise लाइसेंस

Enterprise लाइसेंस समाप्त हो गया है या मान्य नहीं है, इसलिए Enterprise Edition की सुविधाएँ प्रतिबंधित हैं। इसे देखने के लिए Admin Dashboard में **सेटिंग्स > लाइसेंस** खोलें, और वहीं इसे नवीनीकृत करें या बदलें। Community सुविधाएँ काम करती रहती हैं।

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -i license
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -i license
```
:::

### संदेश चैनल

सर्वर के किसी संदेश चैनल, जैसे WhatsApp या Telegram, से भेजी जाने वाली सूचनाएँ उस त्रुटि के साथ विफल हो रही हैं जो निष्कर्ष बताता है। Admin Dashboard में **सेटिंग्स** के अंतर्गत चैनल के पेज पर उसके क्रेडेंशियल जाँचें, और वहीं से एक परीक्षण संदेश भेजें।

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -i -E 'whatsapp|telegram'
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -i -E 'whatsapp|telegram'
```
:::

### कस्टम चैनल

सर्वर के किसी कस्टम चैनल से भेजे गए पेज निष्कर्ष में बताए समय से नहीं पहुँचे हैं। Admin Dashboard में **सेटिंग्स > कस्टम चैनल** पर चैनल की **स्थिति** कारण बताती है: उसकी सेवा ने जो स्टेटस लौटाया, या यह कि सेवा ने समय पर जवाब नहीं दिया, कनेक्शन अस्वीकार किया, उसका होस्ट नाम नहीं मिला, या उसका TLS प्रमाणपत्र OneUptime अस्वीकार करता है। सेवा ठीक करें, फिर वहीं **टेस्ट भेजें** चुनें: अगला पेज या टेस्ट जो पहुँच जाता है, निष्कर्ष हटा देता है। [जब कोई चैनल डिलीवर करना बंद कर दे](/docs/self-hosted/custom-notification-channels#जब-कोई-चैनल-डिलीवर-करना-बंद-कर-दे) देखें।

यह देखने के लिए कि OneUptime सेवा तक पहुँचता है या नहीं, OneUptime के अपने सर्वर से पूछें। कोई भी HTTP स्टेटस, यहाँ तक कि त्रुटि स्टेटस भी, का मतलब है कि वह पहुँचता है; वरना त्रुटि बताती है कि क्यों नहीं:

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T app oneuptime in-container fetch '<channel URL>'
```
@tab Kubernetes
```bash
kubectl exec deploy/my-oneuptime-app -- oneuptime in-container fetch '<channel URL>'
```
:::

### Slack और Microsoft Teams

Slack और Microsoft Teams ऐप की सेटिंग्स सर्वर की होती हैं, इसलिए जब कोई एक काम करना बंद करता है, तो वह हर प्रोजेक्ट में एक साथ बंद हो जाता है। हर निष्कर्ष बताता है कि क्या गड़बड़ है, उसके समाधान के साथ, और उसके ऐप की गाइड का लिंक देता है: [Slack](/docs/self-hosted/slack-integration#जब-oneuptime-स्वास्थ्य-कहे-कि-slack-ऐप-काम-नहीं-करता) या [Microsoft Teams](/docs/self-hosted/microsoft-teams-integration#जब-oneuptime-स्वास्थ्य-कहे-कि-microsoft-teams-ऐप-काम-नहीं-करता)। api.slack.com पर अपने Slack ऐप के पेज से, या Azure पोर्टल में ऐप रजिस्ट्रेशन से, मान फिर से कॉपी करें, फिर उन्हें सेट करें:

:::tabs
@tab Docker Compose
```ini title="config.env"
SLACK_APP_CLIENT_ID=
SLACK_APP_CLIENT_SECRET=
SLACK_APP_SIGNING_SECRET=
MICROSOFT_TEAMS_APP_CLIENT_ID=
MICROSOFT_TEAMS_APP_CLIENT_SECRET=
MICROSOFT_TEAMS_APP_TENANT_ID=
```

फिर `npm start` चलाएँ।
@tab Kubernetes
```yaml title="values.yaml"
slackApp:
  clientId:
  clientSecret:
  signingSecret:
microsoftTeamsApp:
  clientId:
  clientSecret:
  tenantId:
```

फिर `helm upgrade` चलाएँ।
:::

### आउटेज सूचनाएँ किसी तक नहीं पहुँचतीं

जब इस सर्वर का ईमेल काम करना बंद कर देता है, तो OneUptime मास्टर एडमिन को ईमेल से नहीं बता सकता। वह उन्हें पुश से बताता है, हर उस डिवाइस पर जिस पर उन्होंने OneUptime ऐप में साइन इन किया है, या SMS से, उस नंबर पर जो Admin Dashboard में **OneUptime स्वास्थ्य** के **आउटेज सूचनाएँ** कार्ड में दिया गया है। निष्कर्ष बताता है कि दोनों में से कोई भी किसी तक नहीं पहुँचेगा: किसी मास्टर एडमिन के पास ऐसा डिवाइस नहीं है जिस तक पुश पहुँचे, और किसी नंबर पर SMS नहीं भेजा जाता। मास्टर एडमिन के रूप में OneUptime ऐप में साइन इन करें, या उस कार्ड पर SMS भेजने के लिए एक नंबर दें, जो सर्वर की अपनी SMS सेटिंग्स से जाता है। फिर वहीं **परीक्षण भेजें** चुनें: यह बताता है कि हर तरीके ने क्या किया। [ईमेल या प्रोब रुकने पर जानकारी पाएँ](/docs/emails/email-providers#ईमेल-या-प्रोब-रुकने-पर-जानकारी-पाएँ) देखें।

:::tabs
@tab Docker Compose
`npm run doctor` यह तब तक बताता है जब तक पुश या SMS किसी मास्टर एडमिन तक न पहुँचे:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` यह तब तक बताता है जब तक पुश या SMS किसी मास्टर एडमिन तक न पहुँचे:

```bash
helm test my-oneuptime --logs
```
:::

### ऑन-कॉल पेज विफल हो रहे हैं

पिछले एक घंटे में, सभी प्रोजेक्ट में, ऑन-कॉल पेज डिलीवर नहीं हो सके: निष्कर्ष बताता है कि कितने, और प्रदाताओं ने किन कोड के साथ जवाब दिया। Admin Dashboard में **OneUptime स्वास्थ्य** के अंतर्गत **डिलीवरी** हर कोड को सूचीबद्ध करता है: उसका अर्थ, वह कितने प्रोजेक्ट को प्रभावित करता है, और वे पेज सर्वर की सेटिंग्स से गए या किसी प्रोजेक्ट की अपनी सेटिंग्स से। कोड जिन सेटिंग्स या प्रदाता खाते का नाम बताता है, उन्हें ठीक करें: सर्वर की सेटिंग्स Admin Dashboard में **सेटिंग्स** के अंतर्गत उनके पेज पर, और किसी प्रोजेक्ट का अपना Twilio खाता, SMTP सर्वर या वर्कस्पेस कनेक्शन उसी प्रोजेक्ट में। हर संदेश, और प्रदाता ने क्या जवाब दिया, उसके प्रोजेक्ट के [सूचना लॉग](/docs/notifications/notification-logs) में है।

विफलताएँ रुकने के एक घंटे बाद निष्कर्ष हट जाता है:

:::tabs
@tab Docker Compose
`npm run doctor` तब तक इसे सूचीबद्ध करता है:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` तब तक इसे सूचीबद्ध करता है:

```bash
helm test my-oneuptime --logs
```
:::

### ऑन-कॉल नीतियां जो शुरू नहीं होतीं

पिछले एक घंटे में ऑन-कॉल नीति के रन शुरू नहीं किए जा सके, इसलिए उन्होंने किसी को पेज नहीं किया: निष्कर्ष बताता है कि कितने। कोई रन तब शुरू नहीं होता जब, उदाहरण के लिए, डेटाबेस का समय समाप्त हो जाता है या उसकी नीति एक पल पहले हटा दी गई थी। `could not be started` वाली पंक्ति में लॉग हर रन की नीति, वह जिस घटना, अलर्ट या एपिसोड के लिए था, और कारण बताता है। उस रिकॉर्ड का ऑन-कॉल टैब वे रन दिखाता है जो शुरू हुए: जिस किसी और की ज़रूरत हो, उसे हाथ से पेज करें। शुरू न हो पाए आखिरी रन के एक घंटे बाद निष्कर्ष हट जाता है।

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep "could not be started"
```

जब `worker` कंटेनर चलते हैं, तो `npm run logs -- worker` भी पढ़ें।
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep "could not be started"
```

`worker.enabled` के साथ `kubectl logs deploy/my-oneuptime-worker` भी पढ़ें।
:::

### ईमेल बाउंस और स्पैम शिकायतें

सर्वर की अपनी मेल सेवा ने बताया कि पिछले 24 घंटों में सर्वर के भेजे गए ईमेल में से बहुत सारे स्थायी रूप से बाउंस हुए, या स्पैम के रूप में चिह्नित किए गए: [बाउंस और स्पैम शिकायतें पढ़ें](/docs/emails/email-providers#बाउंस-और-स्पैम-शिकायतें-पढ़ें) देखें। मेल सेवाएँ ऐसे खाते की समीक्षा करती हैं जिसकी बाउंस दर 5% तक पहुँचती है या जिसकी शिकायत दर 0.1% से ऊपर जाती है, और Amazon SES किसी खाते को 10% या 0.5% पर रोक सकता है: तब सर्वर का भेजा हर ईमेल विफल होता है। दोनों दरें Admin Dashboard में **सेटिंग्स > सूचनाएँ > ईमेल** पर **बाउंस और स्पैम शिकायतें** कार्ड पर हैं।

- बाउंस: उसी पेज पर **मेल सर्वर द्वारा अस्वीकृत पते** हर बाउंस हुए पते को सूचीबद्ध करता है, और हर प्रोजेक्ट का **ईमेल लॉग** बाउंस हुए ईमेल को चिह्नित करता है। उन पतों को स्थिति पृष्ठ सब्सक्राइबर और सूचना विधियों से हटा दें।
- स्पैम शिकायतें: स्थिति पृष्ठ के ईमेल केवल उन सब्सक्राइबर को भेजें जिन्होंने उन्हें माँगा है, और सदस्यता समाप्त करना एक क्लिक की दूरी पर रखें।

दरें केवल उन इवेंट को गिनती हैं जिन्हें सर्वर ने लिया। जो पोस्ट उसने अस्वीकार की, और जो इवेंट वह सहेज नहीं सका, वे ऐप के लॉग में हैं:

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -i "email event"
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep -i "email event"
```
:::

## होस्ट और क्लस्टर से दिखा

OneUptime अंदर से ख़ुद की जाँच करता है, इसलिए वह अपना ऐसा कंटेनर नहीं देख सकता जो बार-बार रीस्टार्ट होता है, सर्वर की भरती डिस्क, या ऐसा पॉड जो कभी शुरू नहीं होता। शेड्यूल किया गया doctor इन्हें बाहर से जाँचता है, और जो मिलता है उसे OneUptime स्वास्थ्य को बताता है: Docker Compose पर **होस्ट से दिखा** के नीचे, और Kubernetes पर **क्लस्टर से दिखा** के नीचे, हर एक अपनी पिछली रिपोर्ट के समय के साथ। ठीक करने लायक निष्कर्ष मास्टर एडमिन को एक बार बताया जाता है, जैसे OneUptime के अपने निष्कर्ष बताए जाते हैं। रिपोर्ट में हर निष्कर्ष के शब्द और सुधार होते हैं, कभी कोई लॉग पंक्ति या सेटिंग नहीं।

- Docker Compose पर, `npm start` हर 15 मिनट पर `npm run doctor -- --report` शेड्यूल करता है, एक systemd टाइमर से, या जहाँ वह systemd इस्तेमाल नहीं कर सकता वहाँ एक cron पंक्ति से। `config.env` में `DOCTOR_SCHEDULE` बताता है कि कितनी बार: `5m`, `10m`, `15m`, `30m` या `1h`, या `off`।
- Kubernetes पर, Helm चार्ट का doctor CronJob हर 15 मिनट पर OneUptime के नेमस्पेस में `diagnose.sh` चलाता है। उसका रोल वहाँ OneUptime के पॉड, इवेंट, Jobs, Deployments, वॉल्यूम क्लेम और ऑटोस्केलर पढ़ता है, और न कोई सीक्रेट, न कोई लॉग, न कोई शेल। आपकी Helm values में `doctor.schedule.everyMinutes` बताता है कि कितनी बार, और `doctor.schedule.enabled: false` इसे बंद करता है।

### होस्ट या क्लस्टर से दिखा

हर निष्कर्ष बताता है कि doctor को क्या मिला, और उसका सुधार। जो जाँच नहीं चल सकी, वह उनके नीचे दिखती है, कारण के साथ और यह भी कि क्या करना है। जब doctor कुछ भी नहीं जाँच सका हो, तो निष्कर्ष यही होता है, कारण और उसकी ज़रूरत के साथ। हर एक को पूरा देखने के लिए doctor चलाएँ:

:::tabs
@tab Docker Compose
```bash
npm run doctor
```

जो यह बताता है, उसे ठीक करें। अगली रिपोर्ट ठीक हो चुकी चीज़ों को छोड़ देती है, और निष्कर्ष हट जाता है।
@tab Kubernetes
```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

जो यह बताता है, उसे ठीक करें। CronJob की अगली रिपोर्ट ठीक हो चुकी चीज़ों को छोड़ देती है, और निष्कर्ष हट जाता है।
:::

### शेड्यूल किए गए doctor से कोई रिपोर्ट नहीं

जब शेड्यूल के दोगुने समय तक कोई रिपोर्ट नहीं आती, तो OneUptime स्वास्थ्य यह बताता है: जो केवल होस्ट या क्लस्टर देखता है, वह तब तक नहीं जाँचा जाता जब तक कोई रिपोर्ट नहीं आती।

:::tabs
@tab Docker Compose
देखें कि शेड्यूल चलता है या नहीं, और किसी रन ने रिपोर्ट क्यों नहीं की:

```bash
systemctl status oneuptime-doctor.timer
journalctl -u oneuptime-doctor.service -n 50
npm run doctor -- --report
```

systemd के बिना, `crontab -l` उसकी पंक्ति दिखाता है, या root के रूप में `/etc/cron.d/oneuptime-doctor`। `npm start` शेड्यूल वापस लगा देता है। इसे रोकने के लिए, `config.env` में `DOCTOR_SCHEDULE=off` सेट करें और `npm start` चलाएँ।
@tab Kubernetes
CronJob के पिछले रन देखें, और किसी एक का लॉग पढ़ें:

```bash
kubectl get cronjob,jobs -l app.kubernetes.io/component=doctor
kubectl logs job/<job>
```

असफल Job अपने लॉग में कारण बताता है। जब OneUptime इंस्टॉल या अपग्रेड हो रहा हो, तब जिस रन को वह अभी तैयार नहीं मिलता, वह बिना त्रुटि के ख़त्म होता है, और अगला रन फिर से जाँच करता है। Kubernetes असफल Job को उसके ख़त्म होने के एक दिन बाद हटा देता है।

इसे रोकने के लिए, अपनी Helm values में `doctor.schedule.enabled` को `false` पर सेट करें और `helm upgrade` चलाएँ। OneUptime स्वास्थ्य आखिरी रिपोर्ट के 7 दिन बाद उसकी रिपोर्ट का इंतज़ार करना बंद कर देता है।
:::

## जो जाँचें नहीं चल सकीं

जब OneUptime वह नहीं पढ़ पाता जिसकी वह जाँच करता है, तो वह उसे स्वस्थ बताने के बजाय यह बताता है: उसके डेटास्टोर की घड़ियाँ, क्या वह टेलीमेट्री अस्वीकार करता है, या क्या `ENCRYPTION_SECRET` वही कुंजी है जिससे डेटाबेस एन्क्रिप्ट किया गया था। कारण ऐप के लॉग में, `AdminHealth` नाम वाली पंक्ति में होता है। अक्सर कोई डेटास्टोर जवाब नहीं देता: पहले वह निष्कर्ष ठीक करें। फिर **फिर से जाँचें** चुनें।

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep AdminHealth
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep AdminHealth
```
:::

## अपनी अलग गाइड वाले निष्कर्ष

ये निष्कर्ष, Docker Compose और Kubernetes के लिए, उस गाइड से लिंक करते हैं जो उन्हें कवर करती है:

| निष्कर्ष | गाइड |
| --- | --- |
| डेटाबेस माइग्रेशन विफल या अब भी चल रहे, और रुका हुआ अपग्रेड | [माइग्रेशन फिर से चलाएँ](/docs/installation/upgrading#माइग्रेशन-फिर-से-चलाएँ) |
| बैकग्राउंड जॉब, क्यू वर्कर, शेड्यूल किए गए जॉब और OneUptime की अपनी जाँचें | [जब कोई सर्वर क्यू पर काम नहीं करता](/docs/self-hosted/architecture#जब-कोई-सर्वर-क्यू-पर-काम-नहीं-करता) |
| बार-बार विफल होने वाले बैकग्राउंड जॉब | [जब बैकग्राउंड जॉब बार-बार विफल होते हैं](/docs/self-hosted/architecture#जब-बैकग्राउंड-जॉब-बार-बार-विफल-होते-हैं) |
| शेड्यूल किए गए जॉब जो नहीं चलते, बार-बार विफल होते हैं या छोड़ दिए जाते हैं | [जब कोई शेड्यूल किया गया जॉब रुक जाता है या बार-बार विफल होता है](/docs/self-hosted/architecture#जब-कोई-शेड्यूल-किया-गया-जॉब-रुक-जाता-है-या-बार-बार-विफल-होता-है) |
| प्रक्रिया पुनरारंभ, मेमोरी, इवेंट लूप और गायब प्रक्रियाएँ | [जब कोई प्रक्रिया बार-बार फिर से शुरू होती है](/docs/self-hosted/architecture#जब-कोई-प्रक्रिया-बार-बार-फिर-से-शुरू-होती-है) |
| मिले-जुले संस्करण, पॉड के बीच अलग-अलग सेटिंग्स, और किसी ग्लोबल प्रोब की रिलीज़ | [जब OneUptime के हिस्से अलग-अलग रिलीज़ या सेटिंग्स चलाते हैं](/docs/self-hosted/architecture#जब-oneuptime-के-हिस्से-अलग-अलग-रिलीज़-या-सेटिंग्स-चलाते-हैं) |
| ग्लोबल Runner | [जब कोई ग्लोबल Runner हार्टबीट भेजना बंद कर देता है](/docs/runbooks/agents#जब-कोई-ग्लोबल-runner-हार्टबीट-भेजना-बंद-कर-दे) |
| ClickHouse के अस्वीकार किए गए इंसर्ट, केवल-पढ़ने वाली टेबल, Keeper और डिस्ट्रीब्यूटेड इंसर्ट | [जब ClickHouse टेलीमेट्री अस्वीकार करता है](/docs/self-hosted/clickhouse-disk#जब-clickhouse-टेलीमेट्री-अस्वीकार-करता-है) |
| प्रतिधारण अवधि पार कर चुकी टेलीमेट्री | [प्रतिधारण अवधि पार कर चुकी टेलीमेट्री](/docs/self-hosted/clickhouse-disk#प्रतिधारण-अवधि-पार-कर-चुकी-टेलीमेट्री) |
| ClickHouse डिस्क के भरने का अनुमान | [जब यह भर जाए](/docs/self-hosted/clickhouse-disk#जब-यह-भर-जाए) |
| हार्टबीट | [OneUptime पर बाहर से नज़र रखें](/docs/installation/docker-compose#oneuptime-पर-बाहर-से-नज़र-रखें), [Kubernetes](/docs/installation/kubernetes#oneuptime-पर-बाहर-से-नज़र-रखें) पर |
| डेटा नहीं मिल रहा, और खोई हुई टेलीमेट्री | [जब OneUptime डेटा प्राप्त नहीं कर रहा हो](/docs/monitor/when-oneuptime-is-not-receiving) |
| पीछे चल रहे ग्लोबल प्रोब, और प्रोब को काम बाँटना | [कोई प्रोब पीछे चल रहा है](/docs/probe/custom-probe#कोई-प्रोब-पीछे-चल-रहा-है) |
| पता, और उस पर लोगों को मिलने वाला प्रमाणपत्र | [HTTPS चालू करें](/docs/installation/self-hosting-guide#https-चालू-करें) |
| DNS और नेटवर्क | [अन्य आउटबाउंड कनेक्शन](/docs/self-hosted/private-network-access#अन्य-आउटबाउंड-कनेक्शन) |
| एन्क्रिप्शन सीक्रेट | [जब ENCRYPTION_SECRET डेटाबेस से मेल नहीं खाता](/docs/self-hosted/secrets#जब-encryption_secret-डेटाबेस-से-मेल-नहीं-खाता), और OneUptime के साथ आए सीक्रेट के लिए [ENCRYPTION_SECRET रोटेट करें](/docs/self-hosted/secrets#encryption_secret-रोटेट-करें) |
| ग्लोबल प्रोब पंजीकरण | [REGISTER_PROBE_KEY](/docs/self-hosted/secrets#register_probe_key) |
| क्लस्टर कुंजी | [ONEUPTIME_SECRET](/docs/self-hosted/secrets#oneuptime_secret) |
| डेटास्टोर पासवर्ड | [डेटास्टोर पासवर्ड](/docs/self-hosted/secrets#डेटास्टोर-पासवर्ड) |
| इनकमिंग ईमेल | [OneUptime कॉन्फ़िगर करें](/docs/self-hosted/sendgrid-inbound-email#oneuptime-कॉन्फ़िगर-करें) |
| Twilio कॉलबैक अस्वीकार | [नेटवर्क एक्सेस कॉन्फ़िगर करें](/docs/self-hosted/twilio-integration#3-नेटवर्क-एक्सेस-कॉन्फ़िगर-करें) |
| Twilio कॉलबैक जो इस सर्वर तक नहीं पहुँचते | [निजी डिप्लॉयमेंट से कॉलबैक प्रकाशित करें](/docs/self-hosted/twilio-integration#निजी-डिप्लॉयमेंट-से-कॉलबैक-प्रकाशित-करें) |
| Helm चार्ट, Kubernetes पर | [चार्ट किस बारे में चेतावनी देता है](/docs/installation/kubernetes#चार्ट-किन-बातों-की-चेतावनी-देता-है) |
| टेलीमेट्री लेखन | [वे सेटिंग्स जिनका डिफ़ॉल्ट बदल गया](/docs/installation/upgrading#सेटिंग्स-जिनका-डिफ़ॉल्ट-बदला) |
| संस्करण, चल रहा अपग्रेड, और किसी नए संस्करण द्वारा माइग्रेट किया गया डेटाबेस | [अपग्रेड करना](/docs/installation/upgrading), स्टैंडअलोन त्वरित शुरुआत पर [त्वरित शुरुआत अपडेट करें](/docs/installation/docker-compose#त्वरित-शुरुआत-अपडेट-करें) |
| डेटास्टोर संस्करण: OneUptime जिन संस्करणों पर चलता है उनसे पुराने, जिनका जीवनकाल समाप्त हो चुका है, या OneUptime जिन पर परखा गया है उनसे नए | [डेटास्टोर संस्करण](/docs/installation/upgrading#डेटास्टोर-संस्करण) |
