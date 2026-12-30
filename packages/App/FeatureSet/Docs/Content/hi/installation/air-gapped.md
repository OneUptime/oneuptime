# एयर-गैप्ड इंस्टॉलेशन

OneUptime को ऐसे Kubernetes क्लस्टर पर इंस्टॉल करें जिसका इंटरनेट तक कोई रास्ता नहीं है, या [Docker Compose](#docker-compose) के साथ किसी अलग सर्वर पर। आप किसी रिलीज़ की इमेज और उसका हस्ताक्षरित Helm चार्ट एयर-गैप्ड नेटवर्क में ले जाते हैं, चार्ट को अपनी रजिस्ट्री की ओर इंगित करते हैं, और Enterprise Edition को ऑफ़लाइन सक्रिय करते हैं। इमेज और चार्ट वही हैं जो हर दूसरे इंस्टॉलेशन के हैं: कोई अलग एयर-गैप्ड एडिशन नहीं है।

:::cards
- [रिलीज़ को एयर-गैप्ड नेटवर्क में लाएँ](#रिलीज़-को-एयर-गैप्ड-नेटवर्क-में-लाएँ): एक स्क्रिप्ट हर इमेज और चार्ट को सहेजती है, और उन्हें आपकी रजिस्ट्री में लोड करती है।
- [अपनी रजिस्ट्री से इंस्टॉल करें](#अपनी-रजिस्ट्री-से-इंस्टॉल-करें): वे वैल्यू जो चार्ट को नेटवर्क के भीतर की ओर इंगित करती हैं।
- [Enterprise Edition को ऑफ़लाइन सक्रिय करें](#enterprise-edition-को-ऑफ़लाइन-सक्रिय-करें): एक हस्ताक्षरित टोकन, जिसकी जाँच इंस्टॉलेशन के भीतर होती है।
- [जो अब भी बाहर कनेक्ट होता है](#जो-अब-भी-बाहर-कनेक्ट-होता-है): बचा हुआ हर कनेक्शन, और उसकी जगह क्या इस्तेमाल करें।
- [Docker Compose](#docker-compose): किसी एक सर्वर को बंडल से, या अपनी रजिस्ट्री से, इंस्टॉल और अपडेट करें।
:::

## शुरू करने से पहले

- **इंटरनेट से जुड़ी एक मशीन**, जिस पर [Helm 3](https://helm.sh/docs/intro/install/) हो, और इमेज कॉपी करने के लिए `crane`, `skopeo` या `docker` में से कोई एक।
- **एयर-गैप्ड नेटवर्क के भीतर एक रजिस्ट्री**, जिससे आपका क्लस्टर इमेज पुल करता है, और अगर वह क्रेडेंशियल माँगती है तो उसके लिए एक Kubernetes पुल सीक्रेट।
- **एयर-गैप्ड नेटवर्क के भीतर एक मशीन**, जो उस रजिस्ट्री तक पहुँचती है, जिस पर वही इमेज टूल हो, और क्लस्टर के लिए `helm` और `kubectl`।

## रिलीज़ को एयर-गैप्ड नेटवर्क में लाएँ

:::steps
### स्क्रिप्ट डाउनलोड करें

इंटरनेट से जुड़ी मशीन पर, वह स्क्रिप्ट डाउनलोड करें जो हर OneUptime देता है, OneUptime Cloud भी:

```bash
curl -fsSL https://oneuptime.com/install/air-gapped -o air-gap.sh
```

### देखें कि रिलीज़ क्या चलाती है

```bash
bash air-gap.sh images --version 14.0.102
```

यह रिलीज़ का चार्ट डाउनलोड करता है और वह हर इमेज प्रिंट करता है जो रिलीज़ चलाती है: OneUptime की अपनी इमेज, और PostgreSQL, ClickHouse और Valkey की वे इमेज जिन्हें चार्ट डिप्लॉय करता है। `--values values.yaml` जोड़ें, ताकि आपकी वैल्यू जो कुछ भी चालू करती हैं, जैसे PgBouncer, vLLM या डेटाबेस ऑपरेटर, उसकी इमेज भी सूचीबद्ध हों, और Enterprise Edition के लिए `--edition enterprise` जोड़ें।

### हस्ताक्षर जाँचें

जब तक Sigstore तक पहुँचा जा सकता है, जाँचें कि हर इमेज और चार्ट वही हैं जिन्हें OneUptime ने प्रकाशित किया: [सप्लाई चेन सुरक्षा](/docs/self-hosted/supply-chain-security) देखें।

### बंडल सहेजें

```bash
bash air-gap.sh save --version 14.0.102 --values values.yaml
```

यह `oneuptime-air-gap-14.0.102` फ़ोल्डर लिखता है: हर इमेज एक फ़ाइल के रूप में, चार्ट उसके हस्ताक्षर के साथ, `diagnose.sh`, जो इंस्टॉलेशन चलने के बाद उसकी जाँच करता है, और `SHA256SUMS`, हर फ़ाइल का एक चेकसम। यह `linux/amd64` इमेज सहेजता है; Arm क्लस्टर के लिए `--platform linux/arm64` जोड़ें।

### फ़ोल्डर को नेटवर्क में ले जाएँ

पूरे फ़ोल्डर को एयर-गैप्ड नेटवर्क में कॉपी करें, जिस भी तरीके से आपका नेटवर्क अनुमति देता है। दूसरी ओर, इसमें किसी भी चीज़ को इंटरनेट की ज़रूरत नहीं है।

### इसे अपनी रजिस्ट्री में पुश करें

एयर-गैप्ड नेटवर्क के भीतर की मशीन पर:

```bash
bash air-gap.sh push --bundle oneuptime-air-gap-14.0.102 --registry registry.example.com
```

यह पहले हर फ़ाइल को `SHA256SUMS` से जाँचता है, और अगर कोई फ़ाइल अलग है तो कुछ भी पुश किए बिना रुक जाता है। फिर यह हर इमेज को उसी नाम और टैग के साथ आपकी रजिस्ट्री के अंतर्गत पुश करता है, और वे वैल्यू प्रिंट करता है जो चार्ट को उस पर इंगित करती हैं। अगर `crane` या `skopeo` को ऐसी रजिस्ट्री तक पहुँचना है जिसके प्रमाणपत्र पर वे भरोसा नहीं करते, तो `--insecure` जोड़ें।
:::

## अपनी रजिस्ट्री से इंस्टॉल करें

ये वैल्यू एक ही सेटिंग, `global.imageRegistry`, से हर इमेज को आपकी रजिस्ट्री पर ले जाती हैं, और हर वह कनेक्शन बंद करती हैं जो OneUptime अपने आप बनाता है:

```yaml title="values.yaml"
global:
  imageRegistry: registry.example.com
image:
  tag: "14.0.102"
imagePullSecrets:
  - name: internal-registry
updateCheck:
  disabled: true
instanceCheckIn:
  disabled: true
dnsConfig:
  nameservers: []
probes:
  one:
    allowPrivateNetworkMonitors: true
    internetAccessCheckEnabled: false
webhooks:
  allowPrivateNetwork: true
```

| सेटिंग | यह क्या करती है |
| --- | --- |
| `global.imageRegistry` | OneUptime की इमेज (उनमें Runner की इमेज भी, जिसे चार्ट के kubectl Job भी चलाते हैं), और PostgreSQL, ClickHouse, Valkey, PgBouncer और vLLM इमेज, आपकी रजिस्ट्री से उन नामों के तहत लेता है जिनका `air-gap.sh push` ने इस्तेमाल किया। |
| `image.tag` | उस रिलीज़ को पिन करती है जिसे आप नेटवर्क में लाए हैं। |
| `imagePullSecrets` | चार्ट जो भी पॉड चलाता है, उसे आपकी रजिस्ट्री का पुल सीक्रेट देती है। |
| `updateCheck.disabled` | GitHub के API से नई रिलीज़ और सुरक्षा सलाहों की दैनिक जाँच रोकती है। [अपडेट और सुरक्षा जाँच](/docs/self-hosted/update-checks) देखें। |
| `instanceCheckIn.disabled` | `oneuptime.com` के साथ दैनिक चेक-इन रोकती है, और साइन-अप फ़ॉर्म में उससे रिलीज़ ईमेल पाने का प्रस्ताव भी। |
| `dnsConfig.nameservers` | उन सार्वजनिक रिज़ॉल्वर को हटा देती है जिन पर प्रोब फ़ॉलबैक करते हैं, ताकि हर लुकअप आपके अपने DNS पर ही रहे। |
| `probes.one.internetAccessCheckEnabled` | प्रोब को `google.com` जैसी जानी-मानी साइटों से यह पूछने से रोकती है कि वह अब भी इंटरनेट तक पहुँचता है या नहीं: वह हर विफल जाँच को जैसी है वैसी ही रिपोर्ट करता है। एयर-गैप्ड नेटवर्क के भीतर के [कस्टम प्रोब](/docs/probe/custom-probe) पर `PROBE_INTERNET_ACCESS_CHECK_ENABLED=false` सेट करें। |
| `probes.one.allowPrivateNetworkMonitors`, `webhooks.allowPrivateNetwork` | मॉनिटर और वेबहुक को निजी पतों तक पहुँचने देती हैं, और एयर-गैप्ड नेटवर्क के भीतर का हर पता निजी ही है। [निजी नेटवर्क पहुँच](/docs/self-hosted/private-network-access) देखें। |

Enterprise Edition के लिए, `image` के नीचे `type: enterprise-edition` जोड़ें। फिर बंडल के चार्ट से इंस्टॉल करें:

```bash
helm install oneuptime oneuptime-air-gap-14.0.102/chart/oneuptime-14.0.102.tgz \
  --namespace oneuptime --create-namespace -f values.yaml
```

> [!NOTE]
> `global.imageRegistry` ऐसी इमेज को जैसी है वैसी छोड़ देता है जिसके नाम में पहले से कोई रजिस्ट्री शामिल है, जैसे CloudNativePG की `ghcr.io/cloudnative-pg/postgresql`। `air-gap.sh push` ऐसी इमेज सूचीबद्ध करता है: हर एक का नाम बताने वाली वैल्यू, जैसे `postgresOperator.cnpg.imageName`, को अपनी रजिस्ट्री में उसकी कॉपी पर सेट करें। चार्ट जिन ऑपरेटर को इंस्टॉल कर सकता है (KEDA, CloudNativePG और Altinity का ClickHouse ऑपरेटर), वे अपनी रजिस्ट्री अपनी ख़ुद की वैल्यू से लेते हैं।

## Enterprise Edition को ऑफ़लाइन सक्रिय करें

जिस Enterprise Edition इंस्टॉलेशन का बाहर कोई रास्ता नहीं है, वह लाइसेंस कुंजी के बजाय हस्ताक्षरित लाइसेंस टोकन से सक्रिय होता है। कोई मास्टर एडमिन **Admin Dashboard > सेटिंग्स > लाइसेंस** पर **इंस्टेंस ID** पढ़ता है, और OneUptime उस इंस्टेंस के लिए एक टोकन जारी करता है। इंस्टॉलेशन टोकन को रिलीज़ में बनी हस्ताक्षर कुंजियों से जाँचता है और कभी OneUptime से संपर्क नहीं करता। [ऑफ़लाइन सक्रियण](/docs/self-hosted/enterprise#ऑफ़लाइन-सक्रियण-एयर-गैप्ड-इंस्टॉल) देखें।

## अपग्रेड करें

अपग्रेड भी इसी रास्ते से होते हैं। अगली रिलीज़ का बंडल `air-gap.sh save --version` से सहेजें, उसे नेटवर्क में ले जाएँ, पुश करें, `image.tag` बदलें, और नए चार्ट के साथ `helm upgrade` चलाने से पहले उस रिलीज़ के नोट [अपग्रेड करना](/docs/installation/upgrading) में पढ़ें। चार्ट डेटाबेस माइग्रेशन आपके क्लस्टर के भीतर, अपने एक अलग Job में चलाता है।

## Docker Compose

जो सर्वर OneUptime को [Docker Compose](/docs/installation/docker-compose) से चलाता है, वह हर रिलीज़ को उसके अपने बंडल में ले जाता है: हर वह इमेज जिसे उसकी compose फ़ाइलें चलाती हैं, डेटाबेस और बैकअप की इमेज भी, और रिलीज़ की फ़ाइलें, जिन्हें `npm start` और `npm run update` चलाते हैं। वही स्क्रिप्ट इसे इंटरनेट से जुड़ी मशीन पर सहेजती है और सर्वर पर लोड करती है। इंटरनेट से जुड़ी मशीन पर इसे git और एक इमेज टूल चाहिए, Helm नहीं; सर्वर को वही चाहिए जो हर Docker Compose इंस्टॉलेशन को चाहिए: Docker Compose के साथ Docker, git और Node.js।

:::steps
### रिलीज़ सहेजें

इंटरनेट से जुड़ी मशीन पर:

```bash
bash air-gap.sh save --compose --version 14.0.102
```

यह `oneuptime-air-gap-14.0.102` फ़ोल्डर लिखता है: हर इमेज एक फ़ाइल के रूप में, रिलीज़ की फ़ाइलें एक git रिपॉजिटरी के रूप में जिसमें केवल वही एक रिलीज़ है, और `SHA256SUMS`। Enterprise Edition के लिए `--edition enterprise` जोड़ें, और Arm सर्वर के लिए `--platform linux/arm64`। `--source` रिलीज़ की फ़ाइलें GitHub के बजाय OneUptime रिपॉजिटरी की आपकी अपनी कॉपी से लेता है।

### इसे सर्वर तक ले जाएँ

पूरे फ़ोल्डर को सर्वर पर कॉपी करें, जिस भी तरीके से आपका नेटवर्क अनुमति देता है।

### इसे इंस्टॉल करें

सर्वर पर:

```bash
bash air-gap.sh load --bundle oneuptime-air-gap-14.0.102 --install oneuptime
```

यह पहले हर फ़ाइल को `SHA256SUMS` से जाँचता है, और अगर कोई फ़ाइल अलग है तो कुछ भी बदले बिना रुक जाता है। फिर यह हर इमेज को Docker में उस नाम से लोड करता है जिससे compose फ़ाइलें उसे चलाती हैं, रिलीज़ की फ़ाइलों को नए फ़ोल्डर `oneuptime` में चेकआउट करता है, और उसकी `config.env` लिखता है, जिसमें `APP_TAG` रिलीज़ पर सेट होता है। वहाँ `HOST` और नीचे की सेटिंग्स सेट करें, फिर OneUptime शुरू करें: `cd oneuptime && npm start`।
:::

`config.env` में ये सेटिंग्स हर वह कनेक्शन बंद करती हैं जो OneUptime अपने आप बनाता है, जैसे ऊपर चार्ट की वैल्यू करती हैं:

```bash title="config.env"
DISABLE_UPDATE_CHECK=true
DISABLE_INSTANCE_CHECK_IN=true
GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false
PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true
ALLOW_PRIVATE_NETWORK_WEBHOOKS=true
```

जो कनेक्शन बचे रहते हैं, वे [जो अब भी बाहर कनेक्ट होता है](#जो-अब-भी-बाहर-कनेक्ट-होता-है) के अंतर्गत हैं। उनकी सेटिंग्स भी `config.env` में हैं: MCP साइन-इन के लिए `DISABLE_MCP_OAUTH_CLIENT_ID_METADATA_DOCUMENTS=true`, प्रमाणपत्र रद्द होने की जाँच के लिए `GLOBAL_PROBE_1_CERTIFICATE_REVOCATION_CHECK_ENABLED=false`, और ClamAV के लिए `CLAMAV_PRIVATE_MIRROR`, `CLAMAV_DISABLE_FRESHCLAM=true` या `CLAMAV_HOST`।

### बंडल से अपडेट करें

अगली रिलीज़ को उसी तरह सहेजें, उसका फ़ोल्डर नेटवर्क में ले जाएँ, और इंस्टॉलेशन के फ़ोल्डर में चलाएँ:

```bash
ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.103 npm run update
```

कुछ भी बदलने से पहले, `npm run update` बंडल की हर फ़ाइल को `SHA256SUMS` से जाँचता है, और यह भी कि बंडल में वही एडिशन है जो यह इंस्टॉलेशन चलाता है, इस सर्वर के प्रोसेसर के लिए। फिर यह रिलीज़ की फ़ाइलें GitHub के बजाय बंडल से लेता है, उन जाँचों के साथ जो हर अपडेट करता है: मेजर संस्करण की जाँच, बैकअप और डिस्क पर जगह। यह फ़ाइलें बदलने से पहले इमेज Docker में लोड करता है, `docker compose pull` छोड़ देता है, `APP_TAG` को रिलीज़ पर सेट करता है और उसे शुरू करता है। पहले [अपग्रेड करना](/docs/installation/upgrading) में रिलीज़ के नोट पढ़ें, और एक बार में एक ही मेजर संस्करण आगे बढ़ें, हर एक के लिए एक बंडल के साथ। `npm run rollback` उसी तरह वापस जाता है, उस रिलीज़ के बंडल से जिस पर वह लौटता है: `ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.102 npm run rollback`।

जब `npm run update` GitHub तक नहीं पहुँच पाता और उसके पास कोई बंडल नहीं होता, तो वह यह बताता है, और यह भी कि बंडल से कैसे अपडेट करें, और कुछ नहीं बदलता।

### अपनी रजिस्ट्री इस्तेमाल करें

इसके बजाय एयर-गैप्ड नेटवर्क के भीतर की किसी रजिस्ट्री से पुल करने के लिए, बंडल को उसमें पुश करें, जैसे चार्ट के लिए:

```bash
bash air-gap.sh push --bundle oneuptime-air-gap-14.0.102 --registry registry.example.com
```

फिर `config.env` में `IMAGE_REGISTRY` को रजिस्ट्री पर सेट करें, जैसा `push` उसे प्रिंट करता है:

```bash title="config.env"
IMAGE_REGISTRY=registry.example.com
```

तब Docker Compose हर इमेज, डेटाबेस की इमेज भी, उससे उन नामों के तहत पुल करता है जो Docker Hub उन्हें देता है, जैसे `registry.example.com/oneuptime/app:14.0.102` और `registry.example.com/postgres:15`। `backup.sh`, `restore.sh` और सर्वर से बाहर की बैकअप कॉपी भी अपनी इमेज उसी से लेते हैं। पाथ वाली रजिस्ट्री, जैसे `registry.example.com:5000/oneuptime`, भी उसी तरह काम करती है। खाली होने पर, इमेज Docker Hub से आती हैं।

रिलीज़ की फ़ाइलें फिर भी उसके बंडल में ही आती हैं: `ONEUPTIME_UPDATE_BUNDLE=<folder> npm run update` उन्हें उससे लेता है और उसकी इमेज भी आपकी रजिस्ट्री के नामों के तहत लोड करता है, इसलिए कुछ भी पुल नहीं होता। अगर एयर-गैप्ड नेटवर्क के भीतर OneUptime रिपॉजिटरी का कोई मिरर इंस्टॉलेशन का `origin` है, तो `npm run update` फ़ाइलें मिरर से लेता है और इमेज आपकी रजिस्ट्री से पुल करता है, बशर्ते आपने रिलीज़ वहाँ पुश कर दी हो।

## जो अब भी बाहर कनेक्ट होता है

ऊपर की वैल्यू के साथ, OneUptime अपने आप आपके नेटवर्क से बाहर कोई कनेक्शन नहीं बनाता। जो बचता है, वह तभी बाहर कनेक्ट होता है जब कोई उसे सेट अप करता है या इस्तेमाल करता है:

| कनेक्शन | कब | एयर-गैप्ड नेटवर्क के भीतर |
| --- | --- | --- |
| मोबाइल ऐप पुश | कोई इस सर्वर पर OneUptime मोबाइल ऐप में साइन इन करता है: पुश `oneuptime.com` पर OneUptime के पुश रिले से होकर जाता है, या आपके अपने टोकन के साथ Expo से। | इसके बजाय लोगों को ईमेल, वेबहुक या अपने नेटवर्क पर किसी चैट सर्वर से पेज करें। [पुश सूचनाएँ](/docs/self-hosted/push-notifications) देखें। Android फ़ोन पर ऐप अपने पेज आपके चलाए पुश सर्वर के ज़रिए पा सकता है: [बिना Google वाले फ़ोन को पेज करें](/docs/self-hosted/push-notifications#unifiedpush-के-साथ-एयर-गैप्ड-पुश) देखें। APNs/FCM के बिना एयर-गैप्ड मोबाइल अलर्टिंग के लिए, आप Enterprise के [कस्टम सूचना चैनल](/docs/self-hosted/custom-notification-channels#mqtt-ब्रोकर-ट्रांसपोर्ट) से सीधे किसी आंतरिक MQTT ब्रोकर पर भी पब्लिश कर सकते हैं। MDM से प्रबंधित Android डिवाइस पर अलर्ट पाने के लिए, इसके साथ [Android MQTT On-Call Companion टेम्पलेट](https://github.com/OneUptime/oneuptime/tree/{{RELEASE_GIT_REF}}/Examples/android-mqtt-oncall-companion) इस्तेमाल करें, जो पूरी तरह Kotlin में लिखा है, GMS के बिना चलता है और जिसका ऑडिट किया जा सकता है। |
| DNS मॉनिटर की DNSSEC जाँच | जिस DNS मॉनिटर का अपना कोई DNS सर्वर नहीं है, वह DNSSEC को `8.8.8.8` से जाँचता है। | हर DNS मॉनिटर को अपना DNS सर्वर दें। |
| डोमेन मॉनिटर | वे पंजीकरण डेटा रजिस्ट्रियों के RDAP सर्वर से पढ़ते हैं, जो IANA के ज़रिए मिलते हैं। | डोमेन मॉनिटर इस्तेमाल न करें। |
| प्रमाणपत्र रद्द होने की जाँच | किसी `https` पते के मॉनिटर के लिए, प्रोब प्रमाणपत्र के जारीकर्ता से, प्रमाणपत्र में दिए पते पर, पूछता है कि क्या उसने उसे रद्द कर दिया है। | अपने प्रमाणपत्र प्राधिकरण के प्रमाणपत्रों के लिए इसे चालू रखें, जो एयर-गैप्ड नेटवर्क के भीतर जवाब देता है। किसी सार्वजनिक प्राधिकरण के प्रमाणपत्रों के लिए `probes.one.certificateRevocationCheckEnabled: false` सेट करें: नहीं तो प्रोब हर उस जारीकर्ता के लिए कुछ सेकंड इंतज़ार करता है जिस तक वह नहीं पहुँच पाता। |
| MCP साइन-इन | जो MCP क्लाइंट अपने मेटाडेटा को किसी पते से बताता है, उसे उसी पते से पढ़ा जाता है। | `mcpOAuth.disableClientIdMetadataDocuments: true` सेट करें। |
| प्रमाणपत्र | जब आप `ssl.provision` चालू करते हैं, तो इंस्टॉलेशन अपने पते के लिए Let's Encrypt से प्रमाणपत्र मँगाता है, और ऐसे स्थिति पृष्ठ के अपने डोमेन के लिए भी जिसके लिए कोई प्रमाणपत्र अपलोड नहीं किया गया। | इंस्टॉलेशन के अपने पते को अपने प्रमाणपत्र से, `ssl.certificate.existingSecret` से, सर्व करें ([अपना प्रमाणपत्र इस्तेमाल करें](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#use-your-own-certificate) देखें), और हर स्थिति पृष्ठ के डोमेन के लिए एक प्रमाणपत्र अपलोड करें। TLS सत्यापन अक्षम किए बिना OneUptime, ClickHouse S3/Ceph/MinIO बैकअप और कोल्ड टियरिंग, तथा SIP Voice Gateway में आंतरिक PKI CA पर विश्वास करने के लिए Helm में `ssl.trustedCaBundle` या Docker Compose में `TRUSTED_CA_CERTIFICATES_FILE` सेट करें। |
| मैलवेयर स्कैनिंग | `clamav.enabled` के साथ, चार्ट का ClamAV शुरू होते समय अपने सिग्नेचर `database.clamav.net` से डाउनलोड करता है, और उन्हें अप-टू-डेट रखता है। | `clamav.privateMirror` को किसी आंतरिक CVD सिग्नेचर मिरर पर सेट करें (आंतरिक CA वाले HTTPS मिरर के लिए `ssl.trustedCaBundle` के साथ), या `clamav.existingSignaturesPvc` में पहले से लोड किए सिग्नेचर के साथ `clamav.disableFreshclam: true` सेट करें, या अपना ख़ुद का ClamAV डेमन चलाएँ और `clamav.host` को उसके पते पर सेट करें। Docker Compose पर, `CLAMAV_PRIVATE_MIRROR` या `CLAMAV_DISABLE_FRESHCLAM=true` सेट करें। |
| इंटीग्रेशन | ईमेल, SMS और कॉल, Slack और Microsoft Teams, होस्ट किए गए AI मॉडल: हर एक तभी, जब आप उसे सेट अप करें। | अपना ख़ुद का मेल सर्वर, एक [SMS और कॉल गेटवे](/docs/self-hosted/sms-and-call-gateway) और [आपका चलाया मॉडल](/docs/ai/llm-provider) इस्तेमाल करें। |

[आपके नेटवर्क से बाहर जाने वाले कनेक्शन](/docs/self-hosted/architecture#आपके-नेटवर्क-से-बाहर-जाने-वाले-कनेक्शन) सेल्फ़-होस्टेड इंस्टॉलेशन के बनाए हर कनेक्शन को, हर एक के पेज के साथ, सूचीबद्ध करता है।

## समस्या निवारण

:::details push "does not match SHA256SUMS" के साथ रुक जाता है
कोई फ़ाइल रास्ते में बदल गई। फ़ोल्डर फिर से कॉपी करें; जब तक हर फ़ाइल मेल नहीं खाती, `push` कुछ भी पुश नहीं करता। `load` और `npm run update` भी इसी तरह रुकते हैं, किसी इमेज को लोड करने या किसी फ़ाइल को बदलने से पहले।
:::

:::details पॉड ImagePullBackOff में अटके रहते हैं
जाँचें कि `imagePullSecrets` ऐसे सीक्रेट का नाम देता है जो रिलीज़ के नेमस्पेस में मौजूद है, और `kubectl describe pod` आपकी रजिस्ट्री के अंतर्गत कोई इमेज दिखाता है। जो इमेज अब भी किसी दूसरी रजिस्ट्री का नाम लेती है, वह ऐसी इमेज है जिसे `global.imageRegistry` जैसी लिखी है वैसी छोड़ देता है: [अपनी रजिस्ट्री से इंस्टॉल करें](#अपनी-रजिस्ट्री-से-इंस्टॉल-करें) के अंतर्गत नोट देखें।
:::

:::details कुछ और काम नहीं करता
बंडल का `diagnose.sh` ऐसे कंप्यूटर पर चलाएँ जिसका `kubectl` क्लस्टर तक पहुँचता है: `bash oneuptime-air-gap-14.0.102/diagnose.sh --namespace oneuptime`। यह पॉड, डेटाबेस और वह पता जाँचता है जिसे लोग खोलते हैं, और बताता है कि क्या ठीक करना है। [अपना इंस्टॉलेशन जाँचें](/docs/installation/kubernetes#अपने-इंस्टॉलेशन-की-जाँच-करें) देखें।
:::

## अगले कदम

:::cards
- [सप्लाई चेन सुरक्षा](/docs/self-hosted/supply-chain-security): हर इमेज और चार्ट को नेटवर्क में ले जाने से पहले जाँचें।
- [हार्डनिंग गाइड](/docs/self-hosted/hardening): किसी विनियमित नेटवर्क के लिए इंस्टॉलेशन को कसकर सुरक्षित करें।
- [NIST SP 800-53 कंट्रोल मैपिंग](/docs/self-hosted/nist-800-53): OneUptime क्या कवर करता है, और क्या आपके ज़िम्मे रहता है।
- [एंटरप्राइज़ संस्करण](/docs/self-hosted/enterprise): एडिशन, लाइसेंसिंग और ऑफ़लाइन सक्रियण।
:::
