# ClickHouse डिस्क

ClickHouse सर्वर की सारी टेलीमेट्री रखता है: उसके लॉग, मेट्रिक्स, ट्रेस, एक्सेप्शन और प्रोफ़ाइल। जब उसकी कोई डिस्क भर जाती है, तो ClickHouse टेलीमेट्री सहेजना बंद कर देता है। OneUptime हर पाँच मिनट में ClickHouse की हर डिस्क जाँचता है, और किसी डिस्क के भरने से पहले मास्टर एडमिन को बताता है।

:::cards
- [आपको क्या बताया जाता है](#आपको-क्या-बताया-जाता-है): एक ईमेल, फिर एक आउटेज सूचना।
- [जब यह भर जाए](#जब-यह-भर-जाए): अनुमान, और हर डिस्क के पिछले 30 दिन।
- [सूचना बदलें या बंद करें](#सूचना-बदलें-या-बंद-करें): ClickHouse पेज पर एक स्विच।
- [ClickHouse को ज़्यादा जगह दें](#clickhouse-को-ज़्यादा-जगह-दें): बड़ी डिस्क, या कम टेलीमेट्री।
- [स्वचालित सफ़ाई](#स्वचालित-सफ़ाई): जगह बनाने के लिए सबसे पुरानी टेलीमेट्री हटाएँ।
- [इन्हें अपने कॉन्फ़िगरेशन से सेट करें](#इन्हें-अपने-कॉन्फ़िगरेशन-से-सेट-करें): नए सर्वर के लिए, Helm वैल्यू या `config.env`।
- [जब ClickHouse टेलीमेट्री अस्वीकार करता है](#जब-clickhouse-टेलीमेट्री-अस्वीकार-करता-है): केवल-पढ़ने योग्य टेबल, और Keeper।
- [प्रतिधारण अवधि पार कर चुकी टेलीमेट्री](#प्रतिधारण-अवधि-पार-कर-चुकी-टेलीमेट्री): ClickHouse को क्या हटा देना चाहिए था, और वह जगह कैसे खाली करें।
:::

## आपको क्या बताया जाता है

सबसे भरी हुई डिस्क गिनी जाती है: क्लस्टर पर, यह किसी भी शार्ड या रेप्लिका की सबसे भरी हुई डिस्क है। वह डिस्क भी गिनी जाती है जिसके 14 दिनों के भीतर भरने का अनुमान हो, चाहे वह कितनी भी भरी हो: [जब यह भर जाए](#जब-यह-भर-जाए) देखें।

| डिस्क का उपयोग | क्या होता है |
| --- | --- |
| 80%, सूचना की सीमा | **OneUptime स्वास्थ्य > क्षमता** **ClickHouse डिस्क** को सीमा के करीब दिखाता है, साथ में वह सेटिंग जो उसे ज़्यादा जगह देती है। हर मास्टर एडमिन को एक ईमेल मिलता है। |
| 14 दिनों के भीतर भरने का अनुमान | सीमा पर जैसा ही। ईमेल बताता है कि डिस्क कब भरेगी। |
| 3 दिनों के भीतर भरने का अनुमान | हर मास्टर एडमिन को दूसरा ईमेल मिलता है, जिसे गंभीर चिह्नित किया गया है। |
| 90% | Every master admin gets the second email, marked critical, and an outage notification by push and SMS, through the channels chosen under **Settings > Notifications > Emails** in the Admin Dashboard. |
| सीमा से 5 अंक नीचे (75%) | फिर से स्वस्थ। अगली बार डिस्क भरने पर, आपको फिर से बताया जाता है। |
| आउटेज सूचना के बाद 85% से नीचे | एक आउटेज सूचना बताती है कि डिस्क में फिर से जगह है। |

हर ईमेल एक बार जाता है। डिस्क में फिर से जगह होने की आउटेज सूचना 5 मिनट के भीतर जाती है, और कोई और आउटेज सूचना ज़्यादा से ज़्यादा घंटे में एक बार।

यह हर सर्वर के लिए चालू है, नया हो या अपग्रेड किया गया। जिस रिलीज़ में यह बंद था, उससे अपग्रेड किया गया सर्वर इसे चालू कर देता है: [अपग्रेड करना](/docs/installation/upgrading#18-में-अन्य-बदलाव) देखें।

## जब यह भर जाए

OneUptime हर ClickHouse डिस्क के भरने का अनुमान उससे लगाता है जो ClickHouse पहले से जानता है: पिछले सात पूरे दिनों में एक दिन की टेलीमेट्री डिस्क पर कितनी जगह लेती है, और प्रतिधारण के उसे हटाने से पहले वह कितने समय तक रहती है। इसलिए जो डिस्क अभी उतने तक भर रही है जितना उसका प्रतिधारण रखता है, उसके भरने की बात नहीं कही जाती: 15 दिन रखी जाने वाली टेलीमेट्री, अपना पहला दिन हटते ही, डिस्क को बढ़ाना बंद कर देती है।

- **OneUptime स्वास्थ्य > क्षमता** और **OneUptime स्वास्थ्य > ClickHouse** हर डिस्क के पिछले 30 दिन दिखाते हैं, और बताते हैं कि वह कब भरेगी, जैसे "40 GB प्रति दिन की दर से, यह लगभग 5 दिन में भर जाएगी", या उसका प्रतिधारण उसे कहाँ स्थिर रखता है, जैसे "इसके प्रतिधारण पर, यह 500 GB में से लगभग 480 GB पर स्थिर हो जाती है"।
- **OneUptime Health > Capacity**, under **Capacity plan**, says whether the disk has room for half again as much as its data settles at, and the size that does: with the `helm upgrade` that sets it on Kubernetes, or as the size to grow the server's disk to on Docker Compose.
- जिस डिस्क के 14 दिनों के भीतर भरने का अनुमान है, वह सीमा के करीब है, चाहे वह कितनी भी भरी हो: हर मास्टर एडमिन को ईमेल मिलता है, जो बताता है कि वह कब भरेगी, और OneUptime स्वास्थ्य उस दिन के साथ एक **ClickHouse डिस्क** निष्कर्ष दिखाता है। 3 दिनों के भीतर होने पर, उन्हें दूसरा ईमेल मिलता है, जिसे गंभीर चिह्नित किया गया है, और निष्कर्ष ठीक करने वाला हो जाता है। पुश और SMS से आउटेज सूचना अब भी 90% उपयोग पर ही जाती है।
- नया सर्वर बताता है कि अभी पर्याप्त इतिहास नहीं है: अनुमान के लिए डिस्क पर तीन दिनों की टेलीमेट्री चाहिए।
- जहाँ ClickHouse के पार्ट पढ़े नहीं जा सकते, जैसे ऐसे नोड पर जो जवाब नहीं देता, वहाँ अनुमान इसके बजाय डिस्क के अपने सैंपल पढ़ता है: पिछले दो हफ़्तों में एक दिन से अगले दिन तक उसके बदलावों का मीडियन।
- जिस टेबल में ऐसी टेलीमेट्री है जिसे ClickHouse को हटा देना चाहिए था, उसके बारे में अनुमान यह मानता है कि वह यह सब रखे रहेगी, क्योंकि उसका प्रतिधारण लागू नहीं हो रहा: [प्रतिधारण अवधि पार कर चुकी टेलीमेट्री](#प्रतिधारण-अवधि-पार-कर-चुकी-टेलीमेट्री) देखें।

OneUptime हर डिस्क का, और क्षमता पेज की हर दूसरी सीमा का, घंटे में एक बार एक सैंपल रखता है, 400 दिनों तक। वर्कर इससे पुराने सैंपल हटा देते हैं।

जो डिस्क भर रही है उसे ज़्यादा जगह देने के लिए, Kubernetes पर `clickhouse.persistence.size` (Altinity ऑपरेटर के साथ `clickhouseOperator.altinity.persistence.size`) बढ़ाएँ और `helm upgrade` चलाएँ। Docker Compose पर, जिस सर्वर पर यह चलता है उसकी डिस्क बढ़ाएँ। या कम टेलीमेट्री रखें: [ClickHouse को ज़्यादा जगह दें](#clickhouse-को-ज़्यादा-जगह-दें) देखें।

## सूचना बदलें या बंद करें

:::steps
### ClickHouse पेज खोलें
Admin Dashboard में, **OneUptime स्वास्थ्य** खोलें, फिर **ClickHouse**।

### क्षमता नीति संपादित करें
**क्षमता नीति संपादित करें** चुनें। **क्षमता अधिक होने पर सूचित करें** बंद करें, या **सूचना की सीमा (%)** बदलें, फिर सहेजें।
:::

- बंद होने पर, ClickHouse की डिस्क के बारे में न कोई ईमेल भेजा जाता है, न कोई आउटेज सूचना। **OneUptime स्वास्थ्य > क्षमता** फिर भी दिखाता है कि वह कितनी भरी है।
- 90% से ऊपर की सीमा के साथ, दूसरा ईमेल और आउटेज सूचना इसके बजाय सीमा पर जाते हैं।

## ClickHouse को ज़्यादा जगह दें

| इंस्टॉलेशन | क्या करें |
| --- | --- |
| Kubernetes (Helm) | `clickhouse.persistence.size`, या Altinity ऑपरेटर के साथ `clickhouseOperator.altinity.persistence.size`, बढ़ाएँ और `helm upgrade` चलाएँ। जब स्टोरेज क्लास अनुमति देती है, तो चार्ट वॉल्यूम को उसी जगह बढ़ा देता है। |
| Docker Compose | जिस सर्वर पर Docker Compose चलता है उसकी डिस्क बढ़ाएँ। ClickHouse अपना डेटा उसी डिस्क पर, `clickhouse` वॉल्यूम में रखता है। |
| कोई भी | कम टेलीमेट्री रखें: **प्रोजेक्ट सेटिंग्स > टेलीमेट्री और APM > डेटा प्रतिधारण** के अंतर्गत उसका प्रतिधारण घटाएँ। [डेटा प्रतिधारण](/docs/telemetry/data-retention) देखें। |

## स्वचालित सफ़ाई

स्वचालित सफ़ाई तब तक बंद रहती है जब तक आप इसे ClickHouse पेज पर चालू न करें।

जब यह चालू होती है, तो किसी डिस्क के सफ़ाई शुरू करने की सीमा (बदले बिना 90%) तक पहुँचने पर OneUptime पूरे क्लस्टर में सबसे पुराने टेलीमेट्री पार्टिशन स्थायी रूप से हटा देता है, जब तक हर डिस्क सफ़ाई के लक्ष्य (बदले बिना 80%) पर वापस न आ जाए। हटाई गई टेलीमेट्री तब तक वापस नहीं लाई जा सकती जब तक आपके पास बैकअप न हो।

## इन्हें अपने कॉन्फ़िगरेशन से सेट करें

Helm या Docker Compose से इंस्टॉल किया गया सर्वर ये सेटिंग्स पहले से बनी हुई लेकर शुरू हो सकता है। इन्हें Helm चार्ट की `clickhouseCapacity` वैल्यू में सेट करें, या Docker Compose के लिए `config.env` में:

```yaml
clickhouseCapacity:
  notifications:
    thresholdPercent: 75
  pruning:
    enabled: true
    thresholdPercent: 90
    targetPercent: 80
```

| Helm वैल्यू | `config.env` | यह क्या लेता है |
| --- | --- | --- |
| `notifications.enabled` | `CLICKHOUSE_CAPACITY_NOTIFICATION_ENABLED` | `true` या `false`। `false` न हो तो चालू |
| `notifications.thresholdPercent` | `CLICKHOUSE_CAPACITY_NOTIFICATION_THRESHOLD_PERCENT` | 1 से 100 तक का पूरा प्रतिशत। सेट न हो तो 80 |
| `pruning.enabled` | `CLICKHOUSE_DATA_PRUNING_ENABLED` | `true` या `false`। `true` न हो तो बंद |
| `pruning.thresholdPercent` | `CLICKHOUSE_DATA_PRUNING_THRESHOLD_PERCENT` | 1 से 100 तक का पूरा प्रतिशत। सेट न हो तो 90 |
| `pruning.targetPercent` | `CLICKHOUSE_DATA_PRUNING_TARGET_PERCENT` | 1 से 100 तक का पूरा प्रतिशत, सफ़ाई शुरू करने की सीमा से कम। सेट न हो तो 80 |

- इन्हें एक ही बार पढ़ा जाता है, जब सर्वर नया होता है। उसके बाद से सेटिंग्स ClickHouse पेज पर रहती हैं, और वह लागू सेटिंग्स दिखाता है।
- बाद में कॉन्फ़िगरेशन में बदला गया मान लागू नहीं होता। उसे पेज पर बदलें।
- हर मान की जाँच वैसे ही होती है जैसे पेज करता है। जो मान अस्वीकार हो जाता, जैसे सफ़ाई शुरू करने की सीमा से ऊपर का लक्ष्य, उसे छोड़ दिया जाता है, और सर्वर का लॉग बताता है कि क्यों। बाकी फिर भी सेट होते हैं।
- OneUptime का डिफ़ॉल्ट रखने के लिए मान खाली छोड़ें।

## जब ClickHouse टेलीमेट्री अस्वीकार करता है

OneUptime जिन ClickHouse टेबल में टेलीमेट्री रखता है, वे सभी रेप्लिकेटेड हैं, और ClickHouse Keeper उनका समन्वय करता है, एक सर्वर पर भी। वहाँ Keeper ClickHouse के अंदर चलता है और अपना लॉग ClickHouse की डिस्क पर रखता है, इसलिए भरी हुई डिस्क Keeper को रोक सकती है। जिस टेबल का Keeper सेशन खो जाता है, वह केवल-पढ़ने योग्य हो जाती है, और ClickHouse जवाब देते रहते हुए भी उसमें हर इंसर्ट अस्वीकार करता है। OneUptime स्वास्थ्य का अवलोकन, और `npm run doctor`, यह बताते हैं:

| निष्कर्ष | इसका मतलब |
| --- | --- |
| **ClickHouse ने इंसर्ट अस्वीकार किए** | पिछले 10 मिनट में ClickHouse ने टेलीमेट्री अस्वीकार की, और बताता है क्यों: `NOT_ENOUGH_SPACE` (भरी हुई डिस्क), `TABLE_IS_READ_ONLY`, `KEEPER_EXCEPTION` या `NO_ZOOKEEPER` (Keeper), `AUTHENTICATION_FAILED` (वह अब OneUptime का ClickHouse पासवर्ड नहीं लेता)। वह टेलीमेट्री सहेजी नहीं गई। |
| **ClickHouse की केवल-पढ़ने योग्य टेबल** | वे टेबल, नाम से, जिन्हें ClickHouse केवल-पढ़ने योग्य रखता है। |
| **ClickHouse Keeper** | ClickHouse, Keeper तक नहीं पहुँच सकता। |
| **ClickHouse डिस्ट्रिब्यूटेड इंसर्ट** | वह टेलीमेट्री, टेबल के साथ, जिसे ClickHouse अपने शार्ड के लिए रखता है और आगे नहीं भेज सका। |

अपने इंस्टॉलेशन पर, नीचे दिए स्टेटमेंट `clickhouse-client` में चलाएँ, और त्रुटि के लिए ClickHouse का लॉग पढ़ें:

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
npm run logs --services=clickhouse
```
@tab Kubernetes
```bash
kubectl exec -it my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --tail=200
```

`my-oneuptime` की जगह अपनी रिलीज़ का नाम लिखें। Altinity ऑपरेटर के साथ, `kubectl get pods` उसके ClickHouse और Keeper पॉड सूचीबद्ध करता है।
:::

केवल-पढ़ने योग्य टेबल वापस लाने के लिए:

:::steps
### ClickHouse को जगह दें
अगर कोई डिस्क भरी हुई है, तो पहले [ClickHouse को ज़्यादा जगह दें](#clickhouse-को-ज़्यादा-जगह-दें)।

### Keeper जाँचें
एक सर्वर पर, Keeper ख़ुद ClickHouse है: Keeper की त्रुटि के लिए ClickHouse का लॉग पढ़ें। Altinity ऑपरेटर के साथ, `<release>-clickhouse-keeper` पॉड जाँचें।

### केवल-पढ़ने योग्य टेबल रीस्टार्ट करें
`clickhouse-client` में, उन्हें सूचीबद्ध करें, फिर हर एक को रीस्टार्ट करें:

```sql
SELECT database, table FROM system.replicas WHERE is_readonly;
SYSTEM RESTART REPLICA oneuptime.LogItemV3Local;
```

अगर ClickHouse कहता है कि Keeper में किसी टेबल का मेटाडेटा खो गया है, तो उस पर इसके बजाय `SYSTEM RESTORE REPLICA` चलाएँ।
:::

शार्ड के लिए रखी गई टेलीमेट्री के लिए, पढ़ें कि वह आगे क्यों नहीं भेजी जा सकी:

```sql
SELECT database, table, error_count, data_files, last_exception FROM system.distribution_queue WHERE data_files > 0;
```

`last_exception` जो बताता है उसे ठीक करें, जैसे बंद पड़ा शार्ड, केवल-पढ़ने योग्य टेबल या भरी हुई डिस्क। फिर ClickHouse फ़ाइलें अपने आप भेज देता है; टेबल पर `SYSTEM FLUSH DISTRIBUTED` उन्हें तुरंत भेज देता है।

## प्रतिधारण अवधि पार कर चुकी टेलीमेट्री

ClickHouse प्रतिधारण अवधि पार कर चुकी टेलीमेट्री को अपने बैकग्राउंड मर्ज में हटाता है: एक प्रतिधारण की एक दिन की पंक्तियाँ एक साथ जाती हैं, उनका प्रतिधारण ख़त्म होने के बाद की पहली आधी रात को। लगभग भरी हुई डिस्क पर मर्ज नहीं चल सकते, और कोई विफल म्यूटेशन उन्हें रोक सकता है। तब टेलीमेट्री बनी रहती है, और डिस्क प्रतिधारण सेटिंग्स की अनुमति से तेज़ी से भरती है।

जब ClickHouse अब भी ऐसी टेलीमेट्री रखता है जिसे उसे कम से कम दो दिन पहले हटा देना चाहिए था, तो OneUptime स्वास्थ्य यह बताता है, टेबल, उनके पार्टिशन और आकार के साथ। **OneUptime स्वास्थ्य > ClickHouse** दिखाता है कि यह ClickHouse की डिस्क की कितनी जगह लेती है, हर रेप्लिका की कॉपी गिनकर, **प्रतिधारण अवधि से पुराना** के रूप में।

- कोई पार्टिशन तभी गिना जाता है जब वह पूरा का पूरा अपने प्रतिधारण से पार हो, हर नोड पर। जिस दिन में किसी भी शार्ड पर अब भी प्रतिधारण के भीतर की टेलीमेट्री है, वह नहीं गिना जाता।
- यह हर नोड पर ClickHouse के पार्ट से पढ़ा जाता है। जब तक कोई नोड जवाब नहीं देता, **प्रतिधारण अवधि से पुराना** एक डैश दिखाता है: इसका पता नहीं लगाया जा सकता।

अपने इंस्टॉलेशन पर, नीचे दिए स्टेटमेंट `clickhouse-client` में चलाएँ:

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
npm run logs --services=clickhouse
```
@tab Kubernetes
```bash
kubectl exec -it my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --tail=200
```

`my-oneuptime` की जगह अपनी रिलीज़ का नाम लिखें। Altinity ऑपरेटर के साथ, `kubectl get pods` उसके ClickHouse और Keeper पॉड सूचीबद्ध करता है।
:::

वह जगह खाली करने के लिए:

:::steps
### ClickHouse को मर्ज करने दें
अगर कोई डिस्क लगभग भरी हुई है, तो [ClickHouse को ज़्यादा जगह दें](#clickhouse-को-ज़्यादा-जगह-दें)। फिर, `clickhouse-client` में, कोई विफल म्यूटेशन ढूँढें, और उसे ठीक करें या ख़त्म करें:

```sql
SELECT database, table, mutation_id, latest_fail_reason FROM system.mutations WHERE latest_fail_reason != '';
```

### प्रतिधारण लागू करें
OneUptime स्वास्थ्य जिन पार्टिशन के नाम बताता है, उनमें से हर एक पर ClickHouse से प्रतिधारण लागू करवाएँ, सबसे पुराने से शुरू करके। वह सबसे पुराने के लिए कमांड दिखाता है, आपके डेटाबेस और क्लस्टर के साथ, जैसे:

```sql
ALTER TABLE oneuptime.LogItemV3Local ON CLUSTER 'oneuptime' MATERIALIZE TTL IN PARTITION ID '20261112';
```

यह केवल वे पंक्तियाँ हटाता है जो अपने प्रतिधारण से पार हैं। पूरा होने तक इसे `system.mutations` में देखते रहें:

```sql
SELECT database, table, mutation_id, parts_to_do, latest_fail_reason FROM system.mutations WHERE NOT is_done;
```

### या पार्टिशन ड्रॉप करें
जगह तुरंत खाली करने के लिए, इसके बजाय पार्टिशन ड्रॉप करें, हर नोड पर। `max_partition_size_to_drop = 0` केवल इस स्टेटमेंट के लिए, 50 GB से बड़ा पार्टिशन ड्रॉप करने से रोकने वाली ClickHouse की सुरक्षा हटा देता है:

```sql
ALTER TABLE oneuptime.LogItemV3Local ON CLUSTER 'oneuptime' DROP PARTITION ID '20261112' SETTINGS max_partition_size_to_drop = 0;
```
:::

## अगले कदम

:::cards
- [साइज़िंग](/docs/installation/sizing): ClickHouse को कितनी डिस्क चाहिए।
- [डेटा प्रतिधारण](/docs/telemetry/data-retention): टेलीमेट्री कितने समय रखी जाती है।
:::
