# OneUptime को स्थानांतरित करें

सेल्फ़-होस्टेड OneUptime को, उसके उपयोगकर्ताओं, मॉनिटर, घटनाओं, सहेजे गए क्रेडेंशियल और प्रोब के साथ, किसी नए Docker Compose सर्वर पर, Docker Compose से Kubernetes पर, किसी नए Kubernetes क्लस्टर पर, या साथ आने वाले PostgreSQL से ऐसे PostgreSQL पर ले जाएँ जिसे आपका क्लाउड प्रदाता चलाता है। कमांड OneUptime 18.4, उसकी स्क्रिप्ट और उसके Helm चार्ट के हैं।

:::cards
- [स्थानांतरित करने से पहले](#स्थानांतरित-करने-से-पहले): वह क्रम जिसका हर स्थानांतरण पालन करता है, और क्यों।
- [Docker Compose से Docker Compose](#docker-compose-से-docker-compose): वही इंस्टॉलेशन, नए सर्वर पर।
- [Docker Compose से Kubernetes](#docker-compose-से-kubernetes): `config.env` से Helm चार्ट तक।
- [Kubernetes से Kubernetes](#kubernetes-से-kubernetes): नए क्लस्टर पर एक रिलीज़।
- [मैनेज्ड PostgreSQL पर](#मैनेज्ड-postgresql-पर): साथ आने वाले PostgreSQL की जगह Amazon RDS, Cloud SQL या Azure Database for PostgreSQL।
- [सेटिंग्स और चार्ट वैल्यू](#सेटिंग्स-और-चार्ट-वैल्यू): हर `config.env` सेटिंग चार्ट की कौन-सी वैल्यू बनती है।
:::

## स्थानांतरित करने से पहले

हर स्थानांतरण में यही चरण होते हैं, इसी क्रम में:

1. **पहले कुंजियाँ।** नए इंस्टॉलेशन के पहली बार शुरू होने से पहले उसे पुराने इंस्टॉलेशन का `ENCRYPTION_SECRET` और उसकी दूसरी कुंजियाँ दें। OneUptime अपने सहेजे क्रेडेंशियल `ENCRYPTION_SECRET` से एन्क्रिप्ट करता है, और किसी दूसरी कुंजी से एन्क्रिप्ट किए गए डेटाबेस पर शुरू नहीं होता। PostgreSQL अपना पासवर्ड सिर्फ़ तब लेता है जब वह अपना डेटाबेस बनाता है, और कोई प्रोब अपने मॉनिटर सिर्फ़ अपनी ही कुंजी के साथ रखता है।
2. **दोनों पर एक ही संस्करण।** पहले पुराने इंस्टॉलेशन को अपडेट करें, फिर वही संस्करण नए पर इंस्टॉल करें। बैकअप किसी नए संस्करण पर भी रीस्टोर होता है, लेकिन एक साथ स्थानांतरण और अपग्रेड करने से एक समस्या के दो कारण हो जाते हैं।
3. **OneUptime को रोककर बैकअप लें।** OneUptime को रोकें, उसके डेटाबेस चलते रहने दें, और उनका बैकअप लें: बैकअप के बाद कुछ भी नहीं लिखा जाता।
4. **खाली डेटाबेस में रीस्टोर करें।** नए इंस्टॉलेशन के डेटाबेस पर OneUptime कभी शुरू नहीं हुआ है।
5. **ClickHouse को ले जाएँ, या अपनी टेलीमेट्री के बिना शुरू करें।** ClickHouse आपके लॉग, ट्रेस और मेट्रिक्स रखता है। उसके अपने `BACKUP` और `RESTORE` उन्हें ले जाते हैं। दोनों छोड़ दें, तो नया इंस्टॉलेशन इनके बिना शुरू होता है।
6. **शुरू करें, और जाँचें।** OneUptime तभी शुरू होता है जब `ENCRYPTION_SECRET` वही कुंजी हो जिससे उसका डेटा एन्क्रिप्ट किया गया था। साइन इन करें, अपने मॉनिटर ढूँढें, और Admin Dashboard में **OneUptime स्वास्थ्य** खोलें: उसमें ठीक करने के लिए कुछ भी सूचीबद्ध नहीं होता।
7. **DNS बदलें, और अपने प्रोब को नए इंस्टॉलेशन की ओर करें।** पुराने को रुका रहने दें: एक ही डेटा के दो इंस्टॉलेशन, दोनों आपकी टीम को पेज करते हैं।

जहाँ Valkey चलता है, जैसे Kubernetes पर, वहाँ उसमें कैश, काउंटर, लॉक और वर्कफ़्लो की वे स्वीकृतियाँ होती हैं जिनका किसी ने अभी जवाब नहीं दिया है, और उसमें से कुछ भी नहीं ले जाया जाता: पहले उन स्वीकृतियों का जवाब दिलवाएँ। उसके बिना, जैसे Docker Compose पर, स्वीकृतियाँ PostgreSQL में होती हैं और उसी के साथ ले जाई जाती हैं। पुराने इंस्टॉलेशन, उसके वॉल्यूम और उसके बैकअप तब तक रखें जब तक नया इंस्टॉलेशन कुछ दिनों तक आपकी उम्मीद के मुताबिक़ न चल ले।

Enterprise Edition पर, Admin Dashboard के बनाए बैकअप नए इंस्टॉलेशन पर रीस्टोर होते हैं, Docker Compose पर भी और Kubernetes पर भी, इसलिए वे किसी इंस्टॉलेशन को Docker Compose से Helm चार्ट पर भी ले जाते हैं: [नए सर्वर पर जाएँ](/docs/installation/backups#नए-सर्वर-पर-जाएँ) देखें। उसका पहला चरण इस पेज का पहला चरण है: कुंजियाँ।

## Docker Compose से Docker Compose

हर कमांड उस सर्वर के `oneuptime` फ़ोल्डर में चलाएँ जिसका नाम उसके चरण में है।

:::steps
### config.env को नए सर्वर पर कॉपी करें

नए सर्वर पर, release ब्रांच क्लोन करें, जैसा [OneUptime इंस्टॉल करें](/docs/installation/docker-compose#oneuptime-इंस्टॉल-करें) करता है, और पुराने सर्वर का `config.env` नए फ़ोल्डर में कॉपी करें। `you@old-server:oneuptime` की जगह अपने पुराने सर्वर का पता और फ़ोल्डर रखें:

```bash
git clone --depth 1 --single-branch --branch release https://github.com/OneUptime/oneuptime.git
scp you@old-server:oneuptime/config.env oneuptime/config.env
chmod 600 oneuptime/config.env
```

अभी `npm start` न चलाएँ: पहली बार शुरू होने पर `config.env` के पासवर्ड के साथ डेटाबेस बनते हैं। `HOST` जैसा है वैसा ही रखें: ईमेल के लिंक, स्थिति पृष्ठ, प्रोब और एजेंट, सभी इसका उपयोग करते हैं। OneUptime जो कुंजी किसी फ़ाइल से पढ़ता है ([फ़ाइलों से सीक्रेट पढ़ें](/docs/self-hosted/hardening#फ़ाइलों-से-सीक्रेट-पढ़ें) देखें), वह `config.env` में नहीं होती: वह फ़ाइल और अपनी `docker-compose.override.yml` भी, उन्हीं पाथ पर कॉपी करें।

### पुराने सर्वर को अपडेट करें

पुराने सर्वर को नवीनतम रिलीज़ पर अपडेट करें, जैसा [OneUptime अपडेट करें](/docs/installation/docker-compose#oneuptime-अपडेट-करें) बताता है, ताकि दोनों एक ही संस्करण चलाएँ:

```bash
git checkout release
npm run update
```

फिर जाँचें कि पुराना सर्वर जो संस्करण चलाता है, वही संस्करण नए फ़ोल्डर में है:

```bash
curl -s https://oneuptime.example.com/version
grep '"version"' package.json
```

पहली पंक्ति कहीं भी, अपने पते के साथ चलाएँ, और दूसरी नए सर्वर के `oneuptime` फ़ोल्डर में।

### पुराने सर्वर को रोकें और उसका बैकअप लें

पुराने सर्वर पर, OneUptime को रोकें, सिर्फ़ PostgreSQL और ClickHouse शुरू करें, और उनका बैकअप लें:

```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
npm run backup -- --clickhouse-native-backup="File('move')"
sh Scripts/Install/WithConfig.sh docker compose cp clickhouse:/var/lib/clickhouse/backups/move ./move-clickhouse
```

`npm run backup` PostgreSQL का बैकअप `Backups/db-<date>T<time>Z-v<version>.backup` में लिखता है, और ClickHouse से उसका अपना बैकअप, `move`, उसके वॉल्यूम में लिखवाता है। आख़िरी पंक्ति उसे `move-clickhouse` फ़ोल्डर में कॉपी करती है। ClickHouse के बैकअप को उसके डेटा के लिए दो बार जगह चाहिए: उसके वॉल्यूम में, और `move-clickhouse` में। अपनी टेलीमेट्री पीछे छोड़ने के लिए, सिर्फ़ `npm run backup` चलाएँ, और [नए सर्वर पर ClickHouse रीस्टोर करें](#नए-सर्वर-पर-clickhouse-रीस्टोर-करें) छोड़ दें।

फिर पुराने सर्वर के डेटाबेस भी रोकें:

```bash
npm stop
```

### बैकअप नए सर्वर पर कॉपी करें

पुराने सर्वर से:

```bash
scp -r Backups/db-<date>T<time>Z-v<version>.backup move-clickhouse you@new-server:oneuptime/
```

### नए सर्वर के डेटाबेस शुरू करें

नए सर्वर पर, सिर्फ़ PostgreSQL और ClickHouse शुरू करें। PostgreSQL `config.env` के पासवर्ड के साथ अपना डेटाबेस बनाता है, और डेटाबेस खाली होता है:

```bash
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
```

### नए सर्वर पर ClickHouse रीस्टोर करें

ClickHouse का बैकअप उसके वॉल्यूम में कॉपी करें, उसका मालिक ClickHouse को बनाएँ, और उसे रीस्टोर करें:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse mkdir -p /var/lib/clickhouse/backups
sh Scripts/Install/WithConfig.sh docker compose cp move-clickhouse clickhouse:/var/lib/clickhouse/backups/move
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse chown -R clickhouse:clickhouse /var/lib/clickhouse/backups/move
echo "RESTORE DATABASE oneuptime FROM File('move')" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T clickhouse clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

आखिरी पंक्ति रीस्टोर की id और `RESTORED` छापती है। `oneuptime` `config.env` में `CLICKHOUSE_DATABASE` है: अगर आपने इसे बदला है, तो इसकी जगह अपना नाम लिखें। ClickHouse PostgreSQL से पहले आता है, क्योंकि PostgreSQL रीस्टोर होते ही OneUptime शुरू हो जाता है, नीचे वाले `npm start` से।

### नए सर्वर पर PostgreSQL रीस्टोर करें

```bash
npm run restore -- --no-safety-backup ./db-<date>T<time>Z-v<version>.backup
npm start
```

`npm run restore` जाँचता है कि `ENCRYPTION_SECRET` वही कुंजी है जिससे बैकअप एन्क्रिप्ट किया गया था, और अगर नहीं है तो रुक जाता है। यह बैकअप को एक नए डेटाबेस में रीस्टोर करता है, उसे इस संस्करण तक लाता है, और उसे खाली डेटाबेस की जगह रख देता है। `--no-safety-backup` खाली डेटाबेस का बैकअप नहीं लेता। OneUptime चल नहीं रहा था, इसलिए रीस्टोर उसे शुरू करने का काम `npm start` पर छोड़ देता है, जो **OneUptime is up!** पर ख़त्म होता है। रीस्टोर हर चरण में क्या करता है, इसके लिए [बैकअप और रीस्टोर](/docs/installation/docker-compose#बैकअप-और-रीस्टोर) देखें।

### नए सर्वर की जाँच करें

OneUptime शुरू हो गया, इसलिए `ENCRYPTION_SECRET` वही कुंजी है जिससे आपका डेटा एन्क्रिप्ट किया गया था: OneUptime किसी दूसरी कुंजी से एन्क्रिप्ट किए गए डेटाबेस पर शुरू नहीं होता। पुराने सर्वर के किसी खाते से साइन इन करें, और अपने प्रोजेक्ट, मॉनिटर और घटनाएँ ढूँढें। Admin Dashboard में, **OneUptime स्वास्थ्य** में ठीक करने के लिए कुछ भी सूचीबद्ध नहीं होता। फिर दोनों सर्वर पर ClickHouse के बैकअप की कॉपियाँ हटाएँ:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse rm -rf /var/lib/clickhouse/backups/move
rm -rf move-clickhouse
```

पुराने सर्वर पर, `move` `clickhouse` वॉल्यूम में है, और वॉल्यूम हटाने तक वहीं रहता है।

### DNS को नए सर्वर की ओर करें

`HOST` के DNS रिकॉर्ड को नए सर्वर की ओर करें। उसका प्रोब और उसका Runner पुरानी कुंजियों के साथ चलते हैं, इसलिए वे पुराने सर्वर वाले ही हैं, अपने मॉनिटर समेत। आप जो प्रोब, एजेंट और कलेक्टर कहीं और चलाते हैं, वे `HOST` से जुड़ते हैं, और DNS रिकॉर्ड का पालन करते हैं। पुराने सर्वर को उसके वॉल्यूम के साथ तब तक रुका रहने दें जब तक नया सर्वर कुछ दिनों तक आपकी उम्मीद के मुताबिक़ न चल ले।
:::

## Docker Compose से Kubernetes

`npm run export-helm-values` `config.env` को Helm चार्ट की वैल्यू में बदलता है, और डेटा बैकअप के रूप में जाता है। पहले ये सेट करें, उस कंप्यूटर पर जिस पर आप `helm` और `kubectl` चलाते हैं:

```bash
RELEASE=my-oneuptime     # the release to install
NAMESPACE=oneuptime      # and its namespace
```

:::steps
### config.env को Helm वैल्यू में एक्सपोर्ट करें

Docker Compose सर्वर पर, `oneuptime` फ़ोल्डर में:

```bash
npm run export-helm-values
```

यह `oneuptime-values.yaml` लिखता है: हर उस सेटिंग के लिए चार्ट की वैल्यू जिसे `config.env` ने `config.example.env` से बदला है, और पते, `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, प्रोब और Runner की कुंजियों और डेटाबेस पासवर्ड के लिए हमेशा। OneUptime जो सेटिंग पढ़ता है पर जिसके लिए चार्ट की अपनी कोई वैल्यू नहीं है, वह `extraEnv` में जाती है। यह हर सेटिंग की बनी वैल्यू प्रिंट करता है, और हर उस सेटिंग का नाम बताता है जिसे वह नहीं ले गया, कारण के साथ: वह सूची पढ़ें। फ़ाइल में आपकी कुंजियाँ हैं, इसलिए इसे `config.env` जितना ही सुरक्षित रखें। इसे उस कंप्यूटर पर कॉपी करें जिस पर आप `helm` चलाते हैं।

जो सेटिंग अब भी उस डिफ़ॉल्ट पर है जिसे किसी पुराने `config.example.env` ने दिया था, जैसे `VAPID_SUBJECT=mailto:support@oneuptime.com`, उसे आपने नहीं चुना था। अगर `npm run update` उस डिफ़ॉल्ट को अपने आप बदलता है, तो एक्सपोर्ट उस सेटिंग को चार्ट के डिफ़ॉल्ट पर छोड़ देता है। अगर `npm run update` फ़ैसला आप पर छोड़ता है, तो एक्सपोर्ट उसे ले जाता है। दोनों ही स्थितियों में एक्सपोर्ट सेटिंग का नाम और कारण बताता है। जिस सेटिंग का नाम `ONEUPTIME_KEEP_OLD_DEFAULTS` में है, वह आपकी सेटिंग की तरह ले जाई जाती है।

आपका अपना PostgreSQL, ClickHouse या Valkey, जिसका नाम `DATABASE_HOST`, `CLICKHOUSE_HOST` या `VALKEY_HOST` देता है, `externalPostgres`, `externalClickhouse` या `externalValkey` में जाता है, और चार्ट का अपना बंद कर दिया जाता है। आपका डेटा पहले से वहाँ है: नीचे उसका बैकअप और रीस्टोर छोड़ दें।

### उसी संस्करण का चार्ट इंस्टॉल करें

पता करें कि Docker Compose सर्वर कौन-सा संस्करण चलाता है, फिर उस संस्करण का चार्ट इंस्टॉल करें, अभी OneUptime के अपने पॉड बंद रखकर: `deployment.disableDeployments` सिर्फ़ PostgreSQL, ClickHouse और Valkey शुरू करता है।

```bash
curl -s https://oneuptime.example.com/version
VERSION=18.4.0           # the version it answered
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install $RELEASE oneuptime/oneuptime -n $NAMESPACE --create-namespace --version $VERSION \
  -f oneuptime-values.yaml --set deployment.disableDeployments=true
```

क्लस्टर को जो चाहिए और Docker Compose को नहीं चाहिए था, जैसे उसका ingress, उसके साथ `-f values.yaml` जोड़ें: [चार्ट इंस्टॉल करें](/docs/installation/kubernetes#चार्ट-इंस्टॉल-करें) देखें। तब तक इंतज़ार करें जब तक `kubectl get pods -n $NAMESPACE` PostgreSQL, ClickHouse और Valkey पॉड को `Running` न दिखाए।

### Docker Compose को रोकें और उसका बैकअप लें

Docker Compose सर्वर पर, OneUptime को रोकें, सिर्फ़ PostgreSQL और ClickHouse शुरू करें, और उनका बैकअप लें:

```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
npm run backup -- --clickhouse-native-backup="File('move')"
sh Scripts/Install/WithConfig.sh docker compose cp clickhouse:/var/lib/clickhouse/backups/move ./move-clickhouse
npm stop
```

`Backups/db-<date>T<time>Z-v<version>.backup` और `move-clickhouse` फ़ोल्डर उस कंप्यूटर पर कॉपी करें जिस पर आप `kubectl` चलाते हैं। अपनी टेलीमेट्री पीछे छोड़ने के लिए, सिर्फ़ `npm run backup` चलाएँ, और [Kubernetes पर ClickHouse रीस्टोर करें](#kubernetes-पर-clickhouse-रीस्टोर-करें) छोड़ दें।

### Kubernetes पर PostgreSQL रीस्टोर करें

बैकअप को PostgreSQL पॉड में कॉपी करें, और जाँचें कि डेटाबेस खाली है:

```bash
DUMP=db-<date>T<time>Z-v<version>.backup
POD=$RELEASE-postgresql-0
kubectl cp --retries=5 -c postgresql ./$DUMP $NAMESPACE/$POD:/var/lib/postgresql/data/$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  psql -U postgres -d oneuptimedb -Atc "SELECT count(*) FROM pg_tables WHERE schemaname = 'public'"
```

यह `0` प्रिंट करता है: OneUptime इस पर शुरू नहीं हुआ है। बैकअप को इसमें रीस्टोर करें, उन्हीं फ़्लैग के साथ जिनका `npm run restore` उपयोग करता है, फिर कॉपी हटा दें:

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  pg_restore -U postgres -d oneuptimedb --no-owner --no-acl --no-comments \
    --no-publications --no-subscriptions --no-security-labels --exit-on-error \
    /var/lib/postgresql/data/$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- rm /var/lib/postgresql/data/$DUMP
```

`oneuptimedb` चार्ट का डेटाबेस है, `postgresql.auth.database`, जिसमें आपका अपना `DATABASE_NAME` एक्सपोर्ट किया गया था। ये चरण चार्ट के अपने PostgreSQL के लिए हैं। CloudNativePG के लिए, पहले चार्ट के अपने PostgreSQL पर स्थानांतरित करें, फिर [CloudNativePG पर माइग्रेट करना](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigratePostgresStandaloneToOperator.md) का पालन करें।

### Kubernetes पर ClickHouse रीस्टोर करें

ClickHouse का बैकअप उसके पॉड में कॉपी करें, उसका मालिक ClickHouse को बनाएँ, उसे रीस्टोर करें, फिर कॉपी हटा दें:

```bash
CLICKHOUSE_POD=$RELEASE-clickhouse-shard0-0
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- mkdir -p /var/lib/clickhouse/backups
kubectl cp -c clickhouse ./move-clickhouse $NAMESPACE/$CLICKHOUSE_POD:/var/lib/clickhouse/backups/move
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- chown -R clickhouse:clickhouse /var/lib/clickhouse/backups/move
echo "RESTORE DATABASE oneuptime FROM File('move')" | kubectl exec -i -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- \
  sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- rm -rf /var/lib/clickhouse/backups/move
```

रीस्टोर अपनी id और `RESTORED` प्रिंट करता है। ये चरण चार्ट के अपने ClickHouse के लिए हैं, जो अपना डेटा पॉड के वॉल्यूम पर रखता है: उसे डेटा के साथ-साथ बैकअप के लिए भी जगह चाहिए।

### Kubernetes पर OneUptime शुरू करें

रिलीज़ को `deployment.disableDeployments` के बिना, उसी संस्करण और वैल्यू फ़ाइलों के साथ अपग्रेड करें:

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f oneuptime-values.yaml
```

पहले माइग्रेशन Job चलता है, जिसके पास इस संस्करण के डेटा पर करने को कुछ नहीं होता, फिर OneUptime के पॉड शुरू होते हैं। जब `kubectl get pods -n $NAMESPACE` हर पॉड को `Running` और तैयार दिखाए, तो `helm test $RELEASE -n $NAMESPACE --logs` OneUptime से पूछता है कि उसमें क्या ग़लत है। Docker Compose सर्वर के किसी खाते से साइन इन करें, अपने मॉनिटर ढूँढें, और Admin Dashboard में **OneUptime स्वास्थ्य** खोलें।

### DNS को क्लस्टर की ओर करें

`HOST` के DNS रिकॉर्ड को क्लस्टर के ingress की ओर करें। चार्ट के प्रोब, `probes.one`, की कुंजी `GLOBAL_PROBE_1_KEY` है: यह Docker Compose सर्वर का `probe-1` ही है, अपने मॉनिटर समेत। Docker Compose सर्वर को उसके वॉल्यूम के साथ तब तक रुका रहने दें जब तक क्लस्टर कुछ दिनों तक आपकी उम्मीद के मुताबिक़ न चल ले।
:::

## Kubernetes से Kubernetes

हर कमांड `kubectl` और `helm` के साथ उस क्लस्टर पर चलाएँ जिसका नाम उसके चरण में है: `kubectl config use-context` दोनों को बदल देता है। पहले ये सेट करें:

```bash
RELEASE=my-oneuptime     # the release, the same on both clusters
NAMESPACE=oneuptime      # and its namespace
```

:::steps
### वैल्यू और कुंजियाँ कॉपी करें

पुराने क्लस्टर पर, रिलीज़ की वैल्यू सहेजें, और चार्ट की बनाई कुंजियाँ और पासवर्ड प्रिंट करें:

```bash
helm get values $RELEASE -n $NAMESPACE -o yaml > values.yaml
for name in secrets postgresql clickhouse valkey; do
  kubectl get secret "$RELEASE-$name" -n $NAMESPACE \
    -o go-template='{{range $k, $v := .data}}{{$k}}: {{$v | base64decode}}{{"\n"}}{{end}}'
done
```

यह जो भी कुंजी प्रिंट करता है, उसे `values.yaml` में चार्ट में उसके नाम के तहत सेट करें:

| इस रूप में प्रिंट होता है | इस रूप में सेट करें |
| --- | --- |
| `oneuptime-secret` | `oneuptimeSecret` |
| `encryption-secret` | `encryptionSecret` |
| `register-probe-key` | `registerProbeKey` |
| `probe-<name>` | `probes.<name>.key` |
| `global-runner-key` | `globalRunner.key` |
| `postgres-password` | `postgresql.auth.postgresPassword` |
| `admin-password` | `clickhouse.auth.password` |
| `valkey-password` | `valkey.auth.password` |

जो कुंजियाँ आप अपने खुद के Secret में रखते हैं, जिनके नाम `existingSecret` या `externalSecrets` वैल्यू देती हैं, वे वहीं रहती हैं: वे Secret नए क्लस्टर पर भी बनाएँ। अब `values.yaml` में आपकी कुंजियाँ हैं: इसे उतना ही सुरक्षित रखें जितना उन्हें।

### नए क्लस्टर पर वही संस्करण इंस्टॉल करें

पुराने क्लस्टर पर `helm list -n $NAMESPACE` दिखाता है कि रिलीज़ कौन-सा चार्ट चलाती है, जैसे `oneuptime-18.4.0`। वह संस्करण नए क्लस्टर पर इंस्टॉल करें, अभी OneUptime के अपने पॉड बंद रखकर:

```bash
VERSION=18.4.0
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install $RELEASE oneuptime/oneuptime -n $NAMESPACE --create-namespace --version $VERSION \
  -f values.yaml --set deployment.disableDeployments=true
```

### पुराने क्लस्टर को रोकें और उसका बैकअप लें

पुराने क्लस्टर पर, OneUptime के पॉड रोकें, उसके डेटाबेस चलते रहने दें:

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION \
  --reset-then-reuse-values --set deployment.disableDeployments=true
```

PostgreSQL को उसके पॉड में डंप करें, डंप को बाहर कॉपी करें, और जाँचें कि कॉपी वैसी ही है:

```bash
DUMP=oneuptime-move.dump
POD=$RELEASE-postgresql-0
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  pg_dump -U postgres -d oneuptimedb -Fc -f /var/lib/postgresql/data/$DUMP
kubectl cp --retries=5 -c postgresql $NAMESPACE/$POD:/var/lib/postgresql/data/$DUMP ./$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- sha256sum /var/lib/postgresql/data/$DUMP
sha256sum ./$DUMP
```

फिर ClickHouse से उसका अपना बैकअप लिवाएँ, और उसे बाहर कॉपी करें:

```bash
CLICKHOUSE_POD=$RELEASE-clickhouse-shard0-0
echo "BACKUP DATABASE oneuptime TO File('move')" | kubectl exec -i -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- \
  sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl cp --retries=5 -c clickhouse $NAMESPACE/$CLICKHOUSE_POD:/var/lib/clickhouse/backups/move ./move-clickhouse
```

`BACKUP` अपनी id और `BACKUP_CREATED` प्रिंट करता है। अपनी टेलीमेट्री पीछे छोड़ने के लिए, इसे छोड़ दें।

### नए क्लस्टर पर रीस्टोर करें

नए क्लस्टर पर, `DUMP=oneuptime-move.dump` के साथ, [Kubernetes पर PostgreSQL रीस्टोर करें](#kubernetes-पर-postgresql-रीस्टोर-करें) और [Kubernetes पर ClickHouse रीस्टोर करें](#kubernetes-पर-clickhouse-रीस्टोर-करें) के कमांड से PostgreSQL और ClickHouse रीस्टोर करें।

### नए क्लस्टर पर OneUptime शुरू करें

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f values.yaml
```

इसकी जाँच वैसे ही करें जैसे [Kubernetes पर OneUptime शुरू करें](#kubernetes-पर-oneuptime-शुरू-करें) में।

### DNS को नए क्लस्टर की ओर करें

`HOST` के DNS रिकॉर्ड को नए क्लस्टर के ingress की ओर करें। प्रोब के पास उनकी पुरानी कुंजियाँ हैं, इसलिए वे पुराने क्लस्टर वाले ही हैं, अपने मॉनिटर समेत। पुरानी रिलीज़ को उसके वॉल्यूम के साथ तब तक रुका रहने दें जब तक नया क्लस्टर कुछ दिनों तक आपकी उम्मीद के मुताबिक़ न चल ले।
:::

## मैनेज्ड PostgreSQL पर

OneUptime के PostgreSQL को ऐसे PostgreSQL पर ले जाएँ जिसे आपका क्लाउड प्रदाता चलाता है, जैसे Amazon RDS, Google Cloud SQL या Azure Database for PostgreSQL। OneUptime, ClickHouse और कुंजियाँ जहाँ हैं, वहीं रहती हैं।

:::steps
### डेटाबेस बनाएँ

मैनेज्ड PostgreSQL पर OneUptime के लिए एक उपयोगकर्ता बनाएँ, और एक डेटाबेस जिसका मालिक वह हो। उपयोगकर्ता को डेटाबेस बनाने की अनुमति भी हो: `npm run restore` एक नए डेटाबेस में रीस्टोर करता है, फिर उसका नाम बदलता है।

```sql
CREATE USER oneuptime WITH PASSWORD '<password>' CREATEDB;
CREATE DATABASE oneuptimedb OWNER oneuptime;
```

Docker Compose पर, वही मेजर संस्करण लें जो आपका इंस्टॉलेशन चलाता है, यानी `config.env` में `POSTGRES_VERSION` (नए इंस्टॉलेशन पर 17, सेट न होने पर 15): `npm run backup` उसी संस्करण के `pg_dump` से डंप करता है, जो अपने से नए सर्वर को डंप नहीं कर सकता।

### OneUptime को रोकें और PostgreSQL का बैकअप लें

:::tabs
@tab Docker Compose
```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres
npm run backup
```
@tab Kubernetes
OneUptime के पॉड रोकें और PostgreSQL को उसके पॉड में डंप करें, जैसा [पुराने क्लस्टर को रोकें और उसका बैकअप लें](#पुराने-क्लस्टर-को-रोकें-और-उसका-बैकअप-लें) करता है, डंप को बाहर कॉपी किए बिना। `VERSION` वह चार्ट संस्करण है जिसे रिलीज़ चलाती है, जो `helm list -n $NAMESPACE` दिखाता है।
:::

### OneUptime को मैनेज्ड PostgreSQL की ओर करें

:::tabs
@tab Docker Compose
इन्हें `config.env` में अपने डेटाबेस के पते के साथ सेट करें। `DATABASE_BACKUP_*` सेटिंग्स रात का बैकअप इसी डेटाबेस से लेती रहती हैं, और `DATABASE_RESTORE_*` सेटिंग्स बताती हैं कि अगला चरण कहाँ रीस्टोर करता है:

```ini title="config.env"
DATABASE_HOST=oneuptime.abc123.eu-west-1.rds.amazonaws.com
DATABASE_PORT=5432
DATABASE_USERNAME=oneuptime
DATABASE_PASSWORD=<password>
DATABASE_NAME=oneuptimedb
DATABASE_BACKUP_HOST=oneuptime.abc123.eu-west-1.rds.amazonaws.com
DATABASE_BACKUP_PORT=5432
DATABASE_BACKUP_USERNAME=oneuptime
DATABASE_BACKUP_NAME=oneuptimedb
DATABASE_RESTORE_HOST=oneuptime.abc123.eu-west-1.rds.amazonaws.com
DATABASE_RESTORE_PORT=5432
DATABASE_RESTORE_USERNAME=oneuptime
DATABASE_RESTORE_NAME=oneuptimedb
```

जब आपका प्रदाता TLS माँगे, तो `DATABASE_SSL_ENABLED=true` और `DATABASE_SSL_REJECT_UNAUTHORIZED=true` सेट करें, ताकि OneUptime डेटाबेस का प्रमाणपत्र जाँचे। जिस CA ने उसे साइन किया है, उसे `DATABASE_SSL_CA` में रखें, जब तक किसी सार्वजनिक CA ने साइन न किया हो, जैसे Azure Database for PostgreSQL में: Amazon RDS और Google Cloud SQL का अपना CA है ([हर प्रदाता को कौन सा CA चाहिए](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#tls-to-a-database-of-yours))। `DATABASE_SSL_CERT` और `DATABASE_SSL_KEY` तभी सेट करें जब वह क्लाइंट प्रमाणपत्र माँगे।
@tab Kubernetes
रिलीज़ जिस `values.yaml` के साथ चलती है, उसमें चार्ट का PostgreSQL बंद करें, और अपना PostgreSQL बताएँ:

```yaml title="values.yaml"
postgresql:
  enabled: false
externalPostgres:
  host: oneuptime.abc123.eu-west-1.rds.amazonaws.com
  port: 5432
  username: oneuptime
  password: <password>
  database: oneuptimedb
```

जब आपका प्रदाता TLS माँगे, तो `externalPostgres.ssl.enabled: true` और `externalPostgres.ssl.verify: true` सेट करें, ताकि OneUptime डेटाबेस का प्रमाणपत्र जाँचे, और जिस CA ने उसे साइन किया है, उसे `externalPostgres.ssl.ca` में रखें, जब तक किसी सार्वजनिक CA ने साइन न किया हो ([हर प्रदाता को कौन सा CA चाहिए](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#tls-to-a-database-of-yours))। `externalPostgres.ssl.cert` और `externalPostgres.ssl.key` तभी सेट करें जब वह क्लाइंट प्रमाणपत्र माँगे।
:::

### मैनेज्ड PostgreSQL में रीस्टोर करें

:::tabs
@tab Docker Compose
```bash
npm run restore -- --no-safety-backup
npm start
```
रीस्टोर सबसे नए बैकअप को, यानी जो आपने अभी बनाया, मैनेज्ड PostgreSQL पर एक नए डेटाबेस में ले जाता है, और उसे खाली डेटाबेस की जगह रख देता है। फिर `npm start` उस पर OneUptime शुरू करता है।
@tab Kubernetes
PostgreSQL पॉड से डंप को मैनेज्ड PostgreSQL में रीस्टोर करें, जिस तक पॉड को पहुँचना होगा:

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- env PGPASSWORD='<password>' \
  pg_restore -h oneuptime.abc123.eu-west-1.rds.amazonaws.com -U oneuptime -d oneuptimedb \
    --no-owner --no-acl --no-comments --no-publications --no-subscriptions \
    --no-security-labels --exit-on-error /var/lib/postgresql/data/$DUMP
```

फिर नई वैल्यू के साथ OneUptime शुरू करें:

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f values.yaml
```
:::

### मैनेज्ड PostgreSQL पर OneUptime की जाँच करें

साइन इन करें, अपने मॉनिटर ढूँढें, और Admin Dashboard में **OneUptime स्वास्थ्य** खोलें। साथ आने वाले PostgreSQL का डेटा जहाँ था वहीं रहता है: Docker Compose पर `postgres` वॉल्यूम में, जिस पर `postgres` कंटेनर चलता रहता है, और Kubernetes पर `$RELEASE-postgresql` के `PersistentVolumeClaim` में। जब OneUptime कुछ दिनों तक मैनेज्ड PostgreSQL पर आपकी उम्मीद के मुताबिक़ चल ले, तब उसे हटा दें।
:::

## सेटिंग्स और चार्ट वैल्यू

`npm run export-helm-values` हर उस `config.env` सेटिंग के लिए चार्ट को वैल्यू देता है जिसकी चार्ट में वैल्यू है, और बाकी के नाम बताता है। स्थानांतरण के लिए सबसे ज़रूरी ये हैं:

| `config.env` | चार्ट की वैल्यू |
| --- | --- |
| `HOST`, `HTTP_PROTOCOL` | `host`, `httpProtocol` |
| `ENCRYPTION_SECRET` | `encryptionSecret` |
| `ONEUPTIME_SECRET` | `oneuptimeSecret` |
| `REGISTER_PROBE_KEY` | `registerProbeKey` |
| `GLOBAL_PROBE_1_KEY`, `GLOBAL_PROBE_1_NAME`, `GLOBAL_PROBE_1_DESCRIPTION` | `probes.one.key`, `probes.one.name`, `probes.one.description` |
| `GLOBAL_RUNNER_KEY` | `globalRunner.key` |
| `DATABASE_PASSWORD` | `postgresql.auth.postgresPassword`, or `externalPostgres.password` |
| `DATABASE_HOST`, `DATABASE_PORT`, `DATABASE_USERNAME`, `DATABASE_NAME` | `externalPostgres.host`, `externalPostgres.port`, `externalPostgres.username`, `externalPostgres.database` |
| `DATABASE_SSL_CA`, `DATABASE_SSL_CERT`, `DATABASE_SSL_KEY` | `externalPostgres.ssl.ca`, `externalPostgres.ssl.cert`, `externalPostgres.ssl.key` |
| `DATABASE_SSL_ENABLED`, `DATABASE_SSL_REJECT_UNAUTHORIZED` | `externalPostgres.ssl.enabled`, `externalPostgres.ssl.verify` |
| `CLICKHOUSE_PASSWORD` | `clickhouse.auth.password`, or `externalClickhouse.password` |
| `CLICKHOUSE_HOST`, `CLICKHOUSE_PORT`, `CLICKHOUSE_USER`, `CLICKHOUSE_DATABASE` | `externalClickhouse.host`, `externalClickhouse.port`, `externalClickhouse.username`, `externalClickhouse.database` |
| `VALKEY_PASSWORD` | `valkey.auth.password`, or `externalValkey.password` |
| `VALKEY_HOST`, `VALKEY_PORT`, `VALKEY_USERNAME`, `VALKEY_DB` | `externalValkey.host`, `externalValkey.port`, `externalValkey.username`, `externalValkey.database` |
| `VALKEY_TLS_ENABLED`, `VALKEY_TLS_CA` | `externalValkey.tls.enabled`, `externalValkey.tls.ca` |
| Enterprise Edition का `APP_TAG`, या `IS_ENTERPRISE_EDITION` | `image.type: enterprise-edition` |
| `PROVISION_SSL`, `LETS_ENCRYPT_NOTIFICATION_EMAIL`, `LETS_ENCRYPT_ACCOUNT_KEY` | `ssl.provision`, `letsEncrypt.email`, `letsEncrypt.accountKey` |
| `GLOBAL_EMAIL_*` | `email.*` |
| `GLOBAL_TWILIO_*` | `twilio.*` |
| OneUptime जो सेटिंग पढ़ता है पर चार्ट में जिसकी कोई वैल्यू नहीं है, जैसे `HSTS_MAX_AGE_SECONDS` | `extraEnv` |

जब `DATABASE_HOST`, `CLICKHOUSE_HOST` या `VALKEY_HOST` आपके अपने सर्वर का नाम देता है, तो चार्ट का अपना सर्वर बंद कर दिया जाता है: `postgresql.enabled`, `clickhouse.enabled` या `valkey.enabled` `false` होता है। चार्ट का संस्करण इमेज चुनता है, इसलिए `APP_TAG` का संस्करण वह `--version` है जिसे आप इंस्टॉल करते हैं।

## समस्या निवारण

:::details RESTORE कहता है कि किसी टेबल में पहले से कुछ डेटा है
OneUptime रीस्टोर से पहले नए ClickHouse पर शुरू हो गया, और उसमें लिख दिया। OneUptime को फिर से रोकें, डेटाबेस चलते रहने दें, फिर नए इंस्टॉलेशन का ClickHouse डेटाबेस हटाएँ, जिसमें अभी आपका कुछ नहीं है, और फिर से रीस्टोर करें। Docker Compose पर:

```bash
echo "DROP DATABASE oneuptime ON CLUSTER 'oneuptime' SYNC" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T clickhouse clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Kubernetes पर, यही पंक्ति ClickHouse पॉड में `clickhouse-client` को भेजें, जैसे रीस्टोर करता है।
:::

:::details RESTORE कहता है Permission denied
बैकअप की कॉपी उस उपयोगकर्ता की है जिसने उसे कॉपी किया, और ClickHouse उसे पढ़ नहीं सकता। रीस्टोर की `chown` वाली पंक्ति फिर से चलाएँ, फिर रीस्टोर।
:::

:::details बैकअप कहता है कि File बैकअप पहले से मौजूद है
पिछली कोशिश ने अपना बैकअप ClickHouse के वॉल्यूम में छोड़ दिया। उसे हटाएँ, फिर से बैकअप लें। Docker Compose पर:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse rm -rf /var/lib/clickhouse/backups/move
```

Kubernetes पर, ClickHouse पॉड में `rm -rf /var/lib/clickhouse/backups/move` चलाएँ।
:::

:::details pg_restore रुक जाता है क्योंकि कुछ पहले से मौजूद है
OneUptime रीस्टोर से पहले चार्ट के डेटाबेस पर शुरू हो गया, और उसने अपनी टेबल बना दीं। नए इंस्टॉलेशन पर, जहाँ डेटाबेस में अभी आपका कुछ नहीं है, उसे हटाएँ, फिर से बनाएँ, और फिर से रीस्टोर करें:

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  psql -U postgres -v ON_ERROR_STOP=1 -c 'DROP DATABASE "oneuptimedb"' -c 'CREATE DATABASE "oneuptimedb"'
```
:::

:::details OneUptime शुरू नहीं होता: ENCRYPTION_SECRET सही कुंजी नहीं है
नए इंस्टॉलेशन का `ENCRYPTION_SECRET` उस कुंजी से अलग है जिससे आपका डेटा एन्क्रिप्ट किया गया था। पुरानी कुंजी सेट करें, जैसा [जब ENCRYPTION_SECRET डेटाबेस से मेल नहीं खाता](/docs/self-hosted/secrets#जब-encryption_secret-डेटाबेस-से-मेल-नहीं-खाता) बताता है, और OneUptime फिर से शुरू करें।
:::

## अगले कदम

:::cards
- [बैकअप](/docs/installation/backups): Enterprise Edition के शेड्यूल किए गए बैकअप, जो किसी इंस्टॉलेशन को स्थानांतरित भी करते हैं।
- [Kubernetes और Helm](/docs/installation/kubernetes): OneUptime को अपने क्लस्टर पर चलाएँ।
- [सीक्रेट](/docs/self-hosted/secrets): किसी इंस्टॉलेशन की हर कुंजी, और उसे बदलने से क्या टूटता है।
:::
