# हार्डनिंग गाइड

किसी विनियमित या एयर-गैप्ड नेटवर्क के लिए सेल्फ़-होस्टेड OneUptime को कसकर सुरक्षित करें: उसके कंटेनर उतने ही विशेषाधिकार के साथ चलाएँ जितने उन्हें चाहिए, उसका ट्रैफ़िक अपनी सीमा के भीतर रखें, और वे नियंत्रण चालू करें जो सुरक्षा समीक्षाएँ माँगती हैं। हर सेक्शन उस सेटिंग का नाम बताता है जो यह करती है।

OneUptime के लिए कोई DISA STIG नहीं है। यह गाइड उन बातों का पालन करती है जो STIG और SRG समीक्षाएँ आमतौर पर Kubernetes पर चलने वाले किसी ऐप्लिकेशन से माँगती हैं, और बताती है कि कब कोई आवश्यकता OneUptime के बजाय आपका प्लेटफ़ॉर्म पूरी करता है। आपके प्राधिकरण को क्या चाहिए, यह आपका मूल्यांकनकर्ता तय करता है।

:::cards
- [न्यूनतम विशेषाधिकार](#कंटेनर-न्यूनतम-विशेषाधिकार-के-साथ-चलाएँ): हर कंटेनर क्या कर सकता है, और कौन-से ज़्यादा कर सकते हैं और क्यों।
- [नेटवर्क](#ट्रैफ़िक-अपनी-सीमा-के-भीतर-रखें): अपने आप बाहर कोई कनेक्शन नहीं, और नेटवर्क नीतियाँ।
- [पहचान](#तय-करें-कि-कौन-साइन-इन-करता-है): सभी के लिए सिंगल साइन-ऑन, दो कारक, सत्र की सीमाएँ।
- [FIPS 140](#क्रिप्टोग्राफ़ी-और-fips-140): OneUptime की इमेज क्या इस्तेमाल करती हैं, और सत्यापित मॉड्यूल कहाँ लगता है।
:::

## कंटेनर न्यूनतम विशेषाधिकार के साथ चलाएँ

Helm चार्ट हर कंटेनर को वही देता है जो उसे चाहिए, उससे ज़्यादा नहीं, और आपको कुछ सेट नहीं करना पड़ता। OneUptime की सेवाएँ UID 1000 के रूप में चलती हैं, इनग्रेस गेटवे nginx के अपने यूज़र के रूप में, और प्रोब UID 65532 के रूप में। इनमें से कोई भी root के रूप में नहीं चलता, चलते हुए और अधिकार नहीं पाता, और न ही Kubernetes API का टोकन रखता है। ये `RuntimeDefault` seccomp प्रोफ़ाइल के तहत, ऐसे रूट फ़ाइल सिस्टम पर चलते हैं जिसमें ये लिख नहीं सकते।

कुछ कंटेनर जानबूझकर ज़्यादा रखते हैं:

| कंटेनर | वह क्या रखता है | क्यों |
| --- | --- | --- |
| PostgreSQL और ClickHouse | ये root के रूप में शुरू होते हैं, फिर अपने यूज़र में बदल जाते हैं। | उस यूज़र को वह डेटा देने के लिए जो इंस्टॉलेशन के पास पहले से है। |
| प्रोब | `NET_RAW` और `NET_BIND_SERVICE` capabilities | पिंग करने और 1024 से नीचे के पोर्ट पर प्राप्त करने के लिए। |
| ग्लोबल Runner | यूज़र बदलने का अधिकार | हर चरण को उसके अपने यूज़र के रूप में चलाने के लिए। |

इन्हें भी हटाने के लिए, जैसा Pod Security `restricted` लागू करने वाला नेमस्पेस माँगता है, एक मान सेट करें। तब हर चरण Runner के अपने यूज़र के रूप में चलता है:

```yaml title="values.yaml"
platform:
  preset: restricted
```

OpenShift पर `openshift` सेट करें, और GKE Autopilot पर `gke-autopilot`। [हर कंटेनर क्या कर सकता है](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#what-each-container-may-do) में हर कंटेनर और उसका यूज़र दिया है। किसी सेवा के अपने `podSecurityContext` या `containerSecurityContext` में आप जो सेट करते हैं, वह चार्ट के मान से ऊपर रहता है।

चार्ट जानबूझकर कोई CPU सीमा नहीं लगाता। अपनी सीमा तक पहुँचने वाला कंटेनर हर सेकंड के दसवें हिस्से के बाकी समय के लिए रोक दिया जाता है, खाली नोड पर भी, और जिन अनुरोधों का वह जवाब दे रहा है वे सब रुके रहते हैं। अगर आपकी कोई नीति CPU सीमा माँगती है, तो `<service>.resources.limits.cpu` सेट करें।

## ट्रैफ़िक अपनी सीमा के भीतर रखें

- **अपने आप बाहर कोई कनेक्शन नहीं।** [एयर-गैप्ड इंस्टॉलेशन](/docs/installation/air-gapped#अपनी-रजिस्ट्री-से-इंस्टॉल-करें) की वैल्यू के साथ, OneUptime तब तक आपके नेटवर्क से बाहर कोई कनेक्शन नहीं बनाता जब तक कोई इंटीग्रेशन सेट अप नहीं करता। [आपके नेटवर्क से बाहर जाने वाले कनेक्शन](/docs/self-hosted/architecture#आपके-नेटवर्क-से-बाहर-जाने-वाले-कनेक्शन) उनमें से हर एक को सूचीबद्ध करता है।
- **नेटवर्क नीतियाँ।** चार्ट कोई `NetworkPolicy` नहीं बनाता। अपनी ख़ुद की लिखें: अंदर आने वाला ट्रैफ़िक केवल इनग्रेस गेटवे तक जाने दें, सेवाओं को एक-दूसरे, डेटाबेस और आपके DNS तक पहुँचने दें, और बाकी हर egress रोकें। फिर अपने सेट अप किए हर इंटीग्रेशन के लिए egress की अनुमति दें, जैसे आपका मेल सर्वर।
- **निजी पते।** तय करें कि मॉनिटर, वेबहुक और वर्कफ़्लो आपके नेटवर्क के अंदर किन चीज़ों तक पहुँच सकते हैं। [निजी नेटवर्क पहुँच](/docs/self-hosted/private-network-access) देखें।
- Air-gapped malware scanning: when using bundled ClamAV (`clamav.enabled: true` or `COMPOSE_PROFILES=clamav`), set `clamav.privateMirror` (`CLAMAV_PRIVATE_MIRROR`) to an internal CVD signature mirror (with `ssl.trustedCaBundle` or `TRUSTED_CA_CERTIFICATES_FILE` for internal-CA HTTPS mirrors), or set `clamav.disableFreshclam: true` (`CLAMAV_DISABLE_FRESHCLAM=true`) with preloaded signatures in `clamav.existingSignaturesPvc` so ClamAV never connects to `database.clamav.net`.

## आते-जाते ट्रैफ़िक को एन्क्रिप्ट करें

- इंस्टॉलेशन के पते के लिए TLS को अपने लोड बैलेंसर या इनग्रेस पर समाप्त करें, अपने खुद के प्रमाणपत्र प्राधिकरण के प्रमाणपत्र के साथ। इंस्टॉलेशन Let's Encrypt से प्रमाणपत्र तभी ऑर्डर करता है जब आप `ssl.provision` चालू करते हैं।
- `ssl.skipVerification` बंद रहने दें। यह इंस्टॉलेशन की हर कॉल के लिए प्रमाणपत्र जाँच बंद कर देता है; इसके बजाय `ssl.trustedCaBundle` से अपने आंतरिक प्रमाणपत्र प्राधिकरण पर भरोसा करें। देखें [अपने खुद के प्रमाणपत्र प्राधिकरण पर भरोसा करें](/docs/self-hosted/private-network-access#अपने-खुद-के-प्रमाणपत्र-प्राधिकरण-पर-भरोसा-करें)।
- अपने डोमेन पर चलने वाले हर स्थिति पृष्ठ के लिए एक प्रमाणपत्र अपलोड करें: उसके बिना, इंस्टॉलेशन उसे Let's Encrypt से ऑर्डर करता है। [स्थिति पृष्ठ के प्रमाणपत्र](/docs/status-pages/branding-and-domains#ssl-प्रमाणपत्र) देखें।

## भीड़ में भी टिके रहें

स्थिति पृष्ठ पर सबसे बड़ी भीड़ तब आती है जब कुछ डाउन होता है, जब ऐप सबसे ज़्यादा व्यस्त होता है। इनग्रेस गेटवे वह बोझ ऐप से हटा लेता है:

- **स्थिति पृष्ठ का माइक्रो-कैश।** सबके लिए खुले स्थिति पृष्ठ के बारे में ऐप जो जवाब देता है, गेटवे उसे उतने सेकंड तक रखता है जितने ऐप अनुमति देता है, अगले विज़िटर को ख़ुद जवाब देता है, और ऐप के रीस्टार्ट या विफल होने के दौरान भी उसे देता रहता है। वह निजी पेज, पासवर्ड या सिंगल साइन-ऑन के पीछे के पेज, या IP अनुमति-सूची वाले पेज का कुछ नहीं रखता, और `Authorization` हेडर के साथ माँगी गई किसी चीज़ को भी नहीं। इकलौता अपवाद पेज का एम्बेड किया गया स्थिति बैज है, जिसे उसके लिंक वाला कोई भी देख सकता है: जिस बैज को आप बंद करते हैं, या जिसका टोकन आप फिर से बनाते हैं, वह 3 मिनट तक अपने पुराने लिंक पर दिखता रहता है। यह डिफ़ॉल्ट रूप से चालू है: `config.env` में `NGINX_STATUS_PAGE_PROXY_CACHE=false`, या Helm चार्ट में `nginx.statusPageProxyCache.enabled: false`, इसे बंद करता है।
- **पेजों की अपनी फ़ाइलें।** गेटवे OneUptime के पेजों की वे स्क्रिप्ट, स्टाइलशीट और फ़ॉन्ट भी रखता है जिनके नाम उनकी सामग्री के साथ बदलते हैं, जिन्हें ऐप किसी को भी एक साल तक रखने देता है, ताकि भीड़ की पहली विज़िट उन्हें गेटवे से लोड करें, ऐप के रीस्टार्ट होने के दौरान भी।
- **हर विज़िटर पते पर एक रेट लिमिट।** `config.env` में `NGINX_EDGE_RATE_LIMIT=true`, या Helm चार्ट में `nginx.edgeRateLimit.enabled: true`, सार्वजनिक स्थिति पृष्ठ और डैशबोर्ड API पर हर विज़िटर पते को प्रति सेकंड 60 अनुरोधों तक, और एक साथ 120 और तक, सीमित करता है, और उससे आगे `429` जवाब देता है। `NGINX_EDGE_RATE_LIMIT_REQUESTS_PER_SECOND` और `NGINX_EDGE_RATE_LIMIT_BURST`, या `requestsPerSecond` और `burst`, ये संख्याएँ बदलते हैं। इसे केवल वहीं चालू करें जहाँ गेटवे हर विज़िटर का अपना पता देखता है: उसे छिपाने वाली प्रॉक्सी या लोड बैलेंसर के पीछे, सभी विज़िटर एक ही सीमा साझा करते हैं। [विज़िटर के पते](/docs/installation/docker-compose#विज़िटर-के-पते), और Helm चार्ट में `nginx.service.externalTrafficPolicy` देखें।

## तय करें कि कौन साइन इन करता है

- **सिंगल साइन-ऑन।** हर एडिशन में, लोगों को आपके पहचान प्रदाता के ज़रिए SAML या OpenID Connect से साइन इन कराएँ: [SSO](/docs/identity/sso) देखें और, सभी प्रोजेक्ट के लिए एक साथ, [ग्लोबल SSO](/docs/identity/global-sso)। PIV या CAC क्रेडेंशियल स्वीकार करने वाला पहचान प्रदाता उन्हें इसी तरह OneUptime तक लाता है।
- **इसे अनिवार्य करें।** पूरे सर्वर के लिए **Admin Dashboard > सेटिंग्स > सिंगल साइन-ऑन** में **साइन इन के लिए SSO अनिवार्य करें** चालू करें: तब हर प्रोजेक्ट मास्टर एडमिन को छोड़कर सभी से SSO माँगता है, और साइन-इन पेज केवल SSO देता है।
- **साइन-इन लिंक।** साइन-इन पेज लोगों को ईमेल से एक ऐसा लिंक भेजने की पेशकश करता है जो उन्हें उनके पासवर्ड के बिना साइन इन कर देता है; दो-कारक प्रमाणीकरण तब भी लागू रहता है। इसे पेज से हटाने और पहले भेजे गए लिंक रोकने के लिए **Admin Dashboard > सेटिंग्स > प्रमाणीकरण** में **लोगों को ईमेल किए गए लिंक से साइन इन करने दें** बंद करें। देखें [ईमेल किए गए लिंक से साइन इन करें](/docs/introduction/your-account#ईमेल-किए-गए-लिंक-से-साइन-इन-करें)।
- **दो कारक।** पासवर्ड से साइन इन करने वाले लोग दूसरे कारक के रूप में एक ऑथेंटिकेटर ऐप या सुरक्षा कुंजी जोड़ सकते हैं।
- **मास्टर एडमिन के लिए दो कारक।** **Admin Dashboard > सेटिंग्स > प्रमाणीकरण** में **हर मास्टर एडमिन के लिए दो-कारक प्रमाणीकरण अनिवार्य करें** चालू करें, और पासवर्ड या ईमेल से भेजे गए लिंक से साइन इन करने वाला हर मास्टर एडमिन दूसरा चरण भी पूरा करता है, जिसमें बाद में मास्टर एडमिन बनाया गया व्यक्ति भी शामिल है। इसे चालू करने पर जिन मास्टर एडमिन के पास दूसरा कारक नहीं है वे साइन आउट हो जाते हैं, सिवाय उस सत्र के जिसमें इसे चालू किया गया, और उनमें से हर एक अगली बार साइन इन करते समय एक ऑथेंटिकेटर ऐप या सुरक्षा कुंजी सेट करता है। जब तक यह चालू है, कोई भी मास्टर एडमिन अपना दो-कारक प्रमाणीकरण बंद नहीं कर सकता। जिन मास्टर एडमिन के खाते सिंगल साइन-ऑन ने बनाए, उन्हें छोड़ दिया जाता है: उनका पहचान प्रदाता दूसरा कारक माँगता है। केवल ईमेल से भेजे गए लिंक से साइन इन करने पर वे दूसरा चरण भी पूरा करते हैं।
- **खाते।** [SCIM](/docs/identity/scim) (Enterprise Edition) से अपने पहचान प्रदाता से खाते बनाएँ और हटाएँ, ताकि जाने वाला व्यक्ति अपना खाता हटते ही पहुँच खो दे।
- **आमंत्रण के सुझाव।** जब लोग आमंत्रित करने के लिए कोई पता टाइप करते हैं, तो OneUptime उनके प्रोजेक्ट के अपने लोगों को सुझाता है, और सर्वर का हर खाता केवल मास्टर एडमिन को सुझाता है। अगर सर्वर एक से ज़्यादा संगठनों को होस्ट करता है, तो **Admin Dashboard > सेटिंग्स > प्रमाणीकरण** में **इस सर्वर के हर खाते को सुझाएँ** बंद रहने दें: चालू होने पर, यह किसी प्रोजेक्ट में लोगों को आमंत्रित कर सकने वाले हर व्यक्ति को सर्वर के हर खाते का नाम और ईमेल दिखाता है।
- **बिना आमंत्रण के शामिल होना।** जिसे किसी टीम में जोड़ा जाता है, वह पहले एक आमंत्रण स्वीकार करता है। अगर सर्वर एक से ज़्यादा संगठनों को होस्ट करता है, तो **Admin Dashboard > सेटिंग्स > प्रमाणीकरण** में **बिना निमंत्रण के लोगों को टीमों में जोड़ें** बंद रहने दें: चालू होने पर, जो भी लोगों को किसी टीम में जोड़ सकता है, वह सर्वर के किसी भी खाते को उसके मालिक से पूछे बिना अपने प्रोजेक्ट में ला सकता है। देखें [बिना आमंत्रण के लोगों को जोड़ना](/docs/permissions/inviting-people#बिना-आमंत्रण-के-लोगों-को-जोड़ना)।
- **सत्र।** [सत्र की अवधि](/docs/self-hosted/session-length) (Enterprise Edition) से सीमित करें कि साइन-इन कितनी देर चलता है, और कितनी देर बिना उपयोग के रह सकता है।
- **न्यूनतम विशेषाधिकार।** हर व्यक्ति, टीम और API कुंजी को केवल वही अनुमतियाँ दें जिनकी उसे ज़रूरत है, और हर API कुंजी को एक समाप्ति तिथि दें। [अनुमतियाँ](/docs/permissions/index) देखें।

### किसी मास्टर एडमिन को फिर से अंदर आने दें

जिस मास्टर एडमिन का दूसरा चरण या पासवर्ड खो गया हो, वह किसी दूसरे मास्टर एडमिन से उसे रीसेट करने को कहता है। अकेले मास्टर एडमिन को एक कमांड फिर से अंदर आने देता है, जो वहीं चलाया जाता है जहाँ OneUptime चलता है:

:::tabs
@tab Docker Compose
उस फ़ोल्डर से जिसमें OneUptime इंस्टॉल किया गया था:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T app oneuptime recover-admin you@example.com
```
@tab Kubernetes
```bash
kubectl exec deploy/<release>-app -n <namespace> -- oneuptime recover-admin you@example.com
```
:::

यह कमांड खाते के ऑथेंटिकेटर ऐप, पासकी, सुरक्षा कुंजियाँ और बैकअप कोड हटाता है, उसके सत्र समाप्त करता है और नया पासवर्ड चुनने का एक लिंक दिखाता है। लिंक एक बार, एक दिन के भीतर, जिसके पास वह हो उसके लिए काम करता है। पहले दूसरा चरण माँगा जाता था तो अब भी माँगा जाएगा: खाता अगली बार साइन इन करते समय नया सेट करता है। यह कमांड केवल मास्टर एडमिन के लिए काम करता है, और उनके प्रोजेक्ट के [ऑडिट लॉग](/docs/configuration/audit-logs) (Enterprise Edition) में दर्ज होता है।

स्टैंडअलोन त्वरित शुरुआत पर, `docker compose -f compose.quickstart.yml exec -T app oneuptime recover-admin you@example.com` चलाएँ।

## जो होता है, उसे दर्ज करें

- हर प्रोजेक्ट में [ऑडिट लॉग](/docs/configuration/audit-logs) (Enterprise Edition) चालू करें। हर प्रविष्टि दर्ज करती है कि किसने कार्रवाई की, उसने किस संसाधन के साथ क्या किया, और क्या बदला; कोई भी किसी प्रविष्टि को संपादित या हटा नहीं सकता, और वह 7 से 180 दिनों तक रखी जाती है।
- प्रविष्टियों को ज़्यादा समय तक रखने के लिए, उन्हें दर्ज होते ही अपने SIEM, syslog रिसीवर या स्टोरेज में भेजें: [ऑडिट लॉग एक्सपोर्ट](/docs/configuration/audit-log-export) देखें।
- Kubernetes का ऑडिट लॉग, और आपके लोड बैलेंसर और नोड के लॉग, आपके प्लेटफ़ॉर्म से आते हैं।

## सीक्रेट अपने सीक्रेट स्टोर में रखें

चार्ट को जो पासवर्ड और कुंजियाँ चाहिए, वे `values.yaml` में देने के बजाय, अपने बनाए Kubernetes सीक्रेट के रूप में, चार्ट की `existingSecret` वैल्यू और `externalSecrets` के ज़रिए दें। [सीक्रेट](/docs/self-hosted/secrets) उनमें से हर एक को सूचीबद्ध करता है, बताता है कि उसे बदलने से क्या टूटता है, और उसे कैसे रोटेट करें। `encryptionSecret` को केवल उस रोटेशन Job से रोटेट करें जिसका वह वर्णन करता है: अकेला नया मान हर सहेजे गए क्रेडेंशियल को अपठनीय बना देता है। `ENCRYPTION_SECRET` की एक कॉपी अपने बैकअप के साथ रखें: उसके बिना रीस्टोर किया गया बैकअप अपने हर क्रेडेंशियल को खाली पढ़ता है।

### फ़ाइलों से सीक्रेट पढ़ें

इनमें से हर सेटिंग इसके बजाय किसी फ़ाइल से भी आ सकती है। `NAME_FILE` को फ़ाइल के पाथ पर सेट करें, जैसे `ENCRYPTION_SECRET_FILE=/run/secrets/encryption_secret`, और OneUptime `NAME` को फ़ाइल से पढ़ता है, उसके आसपास की स्पेस और लाइन ब्रेक के बिना:

- `ENCRYPTION_SECRET`, `ENCRYPTION_SECRET_PREVIOUS`, `ONEUPTIME_SECRET` और `REGISTER_PROBE_KEY`
- `CLICKHOUSE_PASSWORD`, और Valkey के पासवर्ड: `VALKEY_PASSWORD` और `VALKEY_SENTINEL_PASSWORD`
- सर्वर के ईमेल सीक्रेट: `GLOBAL_EMAIL_SMTP_PASSWORD`, `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET`, `GLOBAL_EMAIL_SENDGRID_API_KEY`, `GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY`, `GLOBAL_EMAIL_MAILGUN_API_KEY`, `GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN` और `GLOBAL_EMAIL_RESEND_API_KEY`
- `GLOBAL_TWILIO_AUTH_TOKEN`, `VAPID_PRIVATE_KEY` और `LETS_ENCRYPT_ACCOUNT_KEY`
- `DATABASE_PASSWORD`, पहले की तरह

जब `NAME` और `NAME_FILE` दोनों सेट हों, तो फ़ाइल का मान लागू होता है। शुरू होते समय OneUptime का लॉग हर उस सेटिंग का नाम बताता है जो उसने किसी फ़ाइल से पढ़ी, और जब `NAME` में कोई दूसरा मान था, तो यह भी बताता है। फ़ाइल में क्या है, यह वह कभी लॉग नहीं करता। जिस फ़ाइल को वह पढ़ नहीं पाता, या जो खाली है, वह उसे रोक देती है, और लॉग सेटिंग और फ़ाइल का नाम बताता है।

### Docker Compose

`config.env` में Docker Compose इंस्टॉलेशन का हर पासवर्ड और कुंजी होती है, इसलिए उसे केवल उसका मालिक पढ़ सके:

- `npm start` और इंस्टॉलर `config.env` को ऐसा बनाते हैं कि केवल उसका मालिक उसे पढ़ और लिख सके (मोड `600`)। आपके द्वारा `config.example.env` से खुद कॉपी किए गए `config.env` के साथ भी `npm start` यही करता है, उसमें सीक्रेट लिखने से पहले।
- `npm start` और `npm run doctor` ऐसे पुराने `config.env` के बारे में चेतावनी देते हैं जिसे सर्वर के दूसरे उपयोगकर्ता पढ़ या बदल सकते हैं। उसे `npm run doctor -- --fix` से निजी बनाएँ, या इससे:

```bash
chmod 600 config.env
```

- `npm start`, `npm run update`, `npm run doctor` और `npm run backup` उस उपयोगकर्ता के रूप में चलाएँ जो `config.env` का मालिक है, या root के रूप में। कोई दूसरा उपयोगकर्ता निजी `config.env` नहीं पढ़ सकता: `npm start`, `npm run update` और `npm run doctor` रुक जाते हैं, और बताते हैं कि वह किसका है और क्या चलाना है। इंस्टॉलेशन किसी दूसरे उपयोगकर्ता को सौंपने के लिए, उसे `sudo chown <user> config.env` से फ़ाइल दें।
- कोई कंटेनर `config.env` नहीं पढ़ता: `npm start` उसकी सेटिंग्स Docker Compose को सौंपता है। निजी `config.env` से खुद OneUptime के लिए कुछ नहीं बदलता।

किसी सीक्रेट को `config.env` से पूरी तरह बाहर रखने के लिए, उसे ऐप को Docker सीक्रेट के रूप में दें। `ENCRYPTION_SECRET` के लिए:

:::steps
### कुंजी एक फ़ाइल में रखें

OneUptime जिस कुंजी के साथ चलता है, उसे ऐसी फ़ाइल में लिखें जिसे केवल ऐप पढ़ सके। ऐप UID 1000 के रूप में चलता है। वही कुंजी रखें: नई कुंजी वह नहीं पढ़ सकती जो OneUptime ने एन्क्रिप्ट किया है।

```bash
sudo install -d -m 700 /etc/oneuptime
sh Scripts/Install/WithConfig.sh sh -c 'printf "%s\n" "$ENCRYPTION_SECRET"' | sudo tee /etc/oneuptime/encryption_secret > /dev/null
sudo chown 1000 /etc/oneuptime/encryption_secret
sudo chmod 400 /etc/oneuptime/encryption_secret
```

### फ़ाइल ऐप को दें

`docker-compose.yml` के बगल में `docker-compose.override.yml` बनाएँ, या इसे अपनी फ़ाइल में जोड़ें:

```yaml title="docker-compose.override.yml"
services:
  app:
    secrets:
      - encryption_secret
  ingress:
    secrets:
      - encryption_secret
    environment:
      ENCRYPTION_SECRET_FILE: /run/secrets/encryption_secret
secrets:
  encryption_secret:
    file: /etc/oneuptime/encryption_secret
```

इनग्रेस कुंजी केवल तब पढ़ता है जब वह अपने प्रमाणपत्र ऐप से नहीं माँग पाता।

### OneUptime को फ़ाइल बताएँ

`config.env` में, `ENCRYPTION_SECRET` खाली करें और फ़ाइल का नाम दें:

```ini title="config.env"
ENCRYPTION_SECRET=
ENCRYPTION_SECRET_FILE=/run/secrets/encryption_secret
```

### OneUptime फिर से शुरू करें

```bash
npm start
```

ऐप बताता है कि उसने कुंजी कहाँ से पढ़ी:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep ENCRYPTION_SECRET_FILE
```

यह `ENCRYPTION_SECRET is read from /run/secrets/encryption_secret, the file ENCRYPTION_SECRET_FILE names.` प्रिंट करता है।
:::

कुंजी की एक कॉपी अपने बैकअप के साथ रखें: `npm run backup` डेटाबेस सहेजता है, और रीस्टोर किए गए डेटाबेस को वही `ENCRYPTION_SECRET` चाहिए।

To rotate a key kept in a file without putting the old key back in `config.env`, copy the old key into a second secret file, mount it for the app, and set `ENCRYPTION_SECRET_PREVIOUS_FILE` in `config.env` to its path while the rotation runs.

`VAPID_PRIVATE_KEY`, `LETS_ENCRYPT_ACCOUNT_KEY`, `GLOBAL_TWILIO_AUTH_TOKEN` और `GLOBAL_EMAIL_` सीक्रेट भी इसी तरह ले जाए जाते हैं, इनग्रेस के बिना: उन्हें केवल ऐप पढ़ता है। `ONEUPTIME_SECRET`, `REGISTER_PROBE_KEY`, `CLICKHOUSE_PASSWORD` और `VALKEY_PASSWORD` को `config.env` में ही रखें: इनग्रेस, प्रोब, और Docker Compose द्वारा चलाए जाने वाले ClickHouse और Valkey भी उन्हें वहीं से पढ़ते हैं।

### Kubernetes

चार्ट हर पॉड को उसके सीक्रेट Kubernetes Secrets से देता है। इसके बजाय उन्हें अपने सीक्रेट स्टोर से पढ़ने के लिए, उन्हें [Secrets Store CSI Driver](https://secrets-store-csi-driver.sigs.k8s.io/) और आपके स्टोर के लिए उसके प्रोवाइडर के साथ फ़ाइलों के रूप में माउंट करें: HashiCorp Vault, AWS Secrets Manager, Azure Key Vault या Google Secret Manager। फिर हर `NAME_FILE` को उसकी फ़ाइल पर सेट करें।

रिलीज़ के नेमस्पेस में `oneuptime-secrets` नाम की एक `SecretProviderClass` बनाएँ जो कुंजी को `encryption-secret` नाम की फ़ाइल में रखे। फिर `values.yaml` में जोड़ें:

```yaml title="values.yaml"
extraVolumes:
  - name: oneuptime-secrets
    csi:
      driver: secrets-store.csi.k8s.io
      readOnly: true
      volumeAttributes:
        secretProviderClass: oneuptime-secrets
extraVolumeMounts:
  - name: oneuptime-secrets
    mountPath: /mnt/secrets
    readOnly: true
extraEnv:
  - name: ENCRYPTION_SECRET_FILE
    value: /mnt/secrets/encryption-secret
```

टॉप-लेवल `extraVolumes`, `extraVolumeMounts` और `extraEnv` हर उस सेवा तक पहुँचते हैं जो ये सीक्रेट पढ़ती है, इसलिए हर सेवा वही कुंजी पढ़ती है। चार्ट अब भी अपने Secret से `ENCRYPTION_SECRET` सेट करता है: फ़ाइल का मान लागू होता है, और हर पॉड का लॉग शुरू होते समय फ़ाइल का नाम बताता है।

To rotate a key mounted from your secret store without copying the old key into a Kubernetes Secret, mount the old key as a second file (such as `/mnt/secrets/encryption-secret-previous`) and set `encryptionSecretRotation.previousSecret.file` to its path. The chart sets `ENCRYPTION_SECRET_PREVIOUS_FILE` on every pod and on the rotation Job.

`ONEUPTIME_SECRET_FILE` के साथ, `helm test`, doctor CronJob और CloudNativePG बैकअप रिपोर्ट क्लस्टर कुंजी उसी फ़ाइल से पढ़ते हैं, इसलिए चार्ट उसे रखने वाला वॉल्यूम उनके पॉड में भी माउंट करता है। दोनों CronJob अपने-अपने सर्विस अकाउंट से चलते हैं, `<release>-doctor` और `<release>-postgresql-cnpg-backup-report`: जो स्टोर सर्विस अकाउंट को नाम से अंदर आने देता है, उसे इन्हें भी आने देना होगा।

इंस्टॉलेशन जिस कुंजी के साथ चलता है, वही अपने स्टोर में रखें। नई कुंजी वह नहीं पढ़ सकती जो OneUptime ने एन्क्रिप्ट किया है। यह चार्ट की बनाई कुंजी प्रिंट करता है:

```bash
kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d
```

HashiCorp Vault के साथ, उसका CSI प्रोवाइडर इस्तेमाल करें। Vault Agent Injector को हर पॉड पर एनोटेशन चाहिए, जिन्हें चार्ट आपको जोड़ने नहीं देता। चार्ट जिन डेटाबेस को चलाता है, उनके पासवर्ड चार्ट के Secrets में ही रहते हैं: डेटाबेस उन्हें वहीं से पढ़ते हैं।

## संग्रहीत डेटा सुरक्षित रखें

OneUptime कॉन्फ़िगरेशन और जॉब क्यू PostgreSQL में, टेलीमेट्री ClickHouse में, और कैश Valkey में रखता है। उनके इस्तेमाल किए वॉल्यूम अपने स्टोरेज प्लेटफ़ॉर्म से एन्क्रिप्ट करें। उनका बैकअप लें, और रीस्टोर आज़माएँ: Enterprise Edition PostgreSQL और ClickHouse का बैकअप आपके चलाए S3-संगत स्टोरेज में लेता है, जैसा [बैकअप](/docs/installation/backups) बताता है।

ClickHouse अपने ख़ुद के रिकॉर्ड भी रखता है। वह अपनी चलाई हर क्वेरी, उसकी वैल्यू भरकर, `system.query_log` में लिखता है, और `debug` और `trace` लॉग स्तरों पर वह अपनी योजना की शर्तें अपने सर्वर लॉग और `system.text_log` में लिखता है। सुरक्षा स्कैन जिन शब्दों को खोजते हैं, उन्हें ऐसे भेजते हैं कि इनमें से कोई भी रिकॉर्ड, किसी भी लॉग स्तर पर, उन्हें नहीं रखता। किसी व्यक्ति की वैल्यू की तुलना करने वाले रीड उन्हें इसी तरह भेजते हैं, और क्लस्टर पर वे उस क्वेरी से भी बाहर रहती हैं जो हर शार्ड को भेजी जाती है और जिसे वह लिख लेता है: कोई खोजा गया पता, उस टोकन के साथ जिसके पीछे कोई scrub नियम उसे छिपाता है, किसी सुरक्षा केस के ईमेल, पते, URL और हैश, थ्रेट इंटेलिजेंस में देखी गई वैल्यू, किसी वॉचलिस्ट की प्रविष्टियाँ, वे पते जिनका नेटवर्क ट्रैफ़िक पढ़ा जाता है, वैल्यू रखने वाला कोई मेट्रिक नाम, और किसी डेटा टाइप के पैटर्न, आपके अपने भी। अगर आप ClickHouse को उसके पुराने analyzer (`enable_analyzer = 0`) पर सेट करते हैं, तो कुछ संस्करणों की `trace` पंक्तियाँ, जिनमें 24.8 भी है, अब भी ऐसी वैल्यू दिखा सकती हैं जिसे इनमें से कोई रीड किसी इंडेक्स से खोजता है। दूसरे रीड अपनी वैल्यू जैसी हैं वैसी भेजते हैं, जैसे लॉग खोज का टेक्स्ट या किसी फ़िल्टर में टाइप किया गया पता। OneUptime का अपना ClickHouse `warning` पर लॉग करता है और अपने सिस्टम लॉग सीमित समय तक रखता है। अगर आप अपना ख़ुद का ClickHouse चलाते हैं, तो यही करें: `<logger><level>warning</level></logger>` सेट करें, और `system.query_log` और `system.text_log` पर एक TTL, जैसा [Clickhouse/config.d](https://github.com/OneUptime/oneuptime/tree/main/Clickhouse/config.d) की फ़ाइलें करती हैं।

## पैच करें

हर रिलीज़ को चलाने से पहले जाँचें, जैसा [सप्लाई चेन सुरक्षा](/docs/self-hosted/supply-chain-security) दिखाता है, और उसके नोट [अपग्रेड करना](/docs/installation/upgrading) में पढ़ें। OneUptime अपनी सुरक्षा सलाहें GitHub पर प्रकाशित करता है; बिना इंटरनेट वाले नेटवर्क पर, [अपडेट जाँच](/docs/self-hosted/update-checks) उन्हें किसी मिरर से पढ़ सकती है और आपके मास्टर एडमिन को बता सकती है जब कोई सलाह आपके चलाए संस्करण को प्रभावित करती है।

इनग्रेस गेटवे nginx चलाता है, जिसे OneUptime अपनी `nginx` इमेज में बनाता है, इसलिए nginx के सुरक्षा सुधार आप तक OneUptime की रिलीज़ में पहुँचते हैं। यह देखने के लिए कि आपका गेटवे कौन-सा nginx चलाता है (Docker Compose पर, उस फ़ोल्डर से जिसमें आपने OneUptime इंस्टॉल किया):

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec ingress nginx -v
```
@tab Kubernetes
```bash
kubectl exec -n <namespace> deploy/<release>-nginx -- nginx -v
```
:::

### जब तक आप अपग्रेड न कर सकें, HTTP/2 बंद रखें

गेटवे आपके इंस्टॉलेशन के अपने पते के HTTPS पोर्ट पर HTTP/2 का उपयोग तभी करता है जब वह उस पते के लिए TLS खुद समाप्त करता है, Let's Encrypt प्रमाणपत्र के साथ (Docker Compose पर `PROVISION_SSL=true`, Kubernetes पर `ssl.provision: true`) या आपके अपने प्रमाणपत्र के साथ (`SSL_CERTIFICATE_FILE`, `ssl.certificate.existingSecret`), और अपने gRPC पर OTLP वाले पोर्ट, 4317, पर बिना TLS के। जब आपका अपना कोई लोड बैलेंसर या इनग्रेस उसके आगे TLS समाप्त करता है, तो गेटवे HTTPS पोर्ट पर केवल HTTP/1.1 का उपयोग करता है।

इसलिए जब nginx HTTP/2 में कोई कमज़ोरी ठीक करता है और आप अभी OneUptime अपग्रेड नहीं कर सकते, तो TLS समाप्त करने वाले गेटवे पर HTTP/2 बंद करें। अपग्रेड करना ही सुधार है, और यह सेटिंग तब तक HTTP/2 बंद रखती है जब तक आप अपग्रेड न कर सकें। उदाहरण के लिए, nginx 1.30.7 ने CVE-2026-123007 और CVE-2026-123633 ठीक किए, जिनसे गेटवे तक पहुँच सकने वाला कोई भी व्यक्ति उसकी worker प्रक्रियाएँ क्रैश कर सकता था, और शायद उनमें कोड चला सकता था। पुराने nginx वाले गेटवे में दोनों हैं, और वह ऐसी रिलीज़ से आता है जिसमें अभी यह सेटिंग नहीं है: उसे अपग्रेड करें।

:::tabs
@tab Docker Compose
```bash title="config.env"
NGINX_HTTP2=off
```

फिर नई `config.env` के साथ कंटेनर फिर से बनाएँ:

```bash
npm run start
```
@tab Kubernetes
```yaml title="values.yaml"
nginx:
  http2: false
```

फिर इसे लागू करें:

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```
:::

तब गेटवे का लॉग `HTTP/2 is off` कहता है। HTTP/2 माँगने वाले अनुरोध को HTTP/1.1 मिलता है: HTTP/2 बंद रहते यह `1.1` प्रिंट करता है, और चालू रहते `2`।

```bash
curl -s -o /dev/null -w '%{http_version}\n' --http2 https://oneuptime.example.com
```

- **क्या काम करना बंद करता है।** आपके इंस्टॉलेशन के पते पर gRPC से OTLP। gRPC को HTTP/2 चाहिए, इसलिए गेटवे एक्सपोर्टर का कनेक्शन अस्वीकार करता है, और एक्सपोर्टर application protocol के बारे में एक TLS त्रुटि बताता है। HTTP पर OTLP काम करता रहता है, और ब्राउज़र HTTP/1.1 पर चले जाते हैं।
- **यह कब तक रहता है।** जब तक आप इसे वापस न बदलें: `NGINX_HTTP2=on`, या Kubernetes पर `nginx.http2: true`। रीस्टार्ट और अपग्रेड इसे बनाए रखते हैं, इसलिए जब आपका गेटवे सुधरा हुआ nginx चलाने लगे, तो इसे वापस बदलें। तब तक, Docker Compose पर `npm start` और `npm run doctor`, और Kubernetes पर `helm install` और `helm upgrade`, बताते हैं कि यह बंद है।
- **यह क्या ठीक नहीं करता।** HTTP/2 के बाहर की कोई भी चीज़। nginx 1.30.7 ने CVE-2026-118899 भी ठीक किया, TLS 1.3 पर एक denial of service जो प्रमाणपत्र वाले हर HTTPS listener तक पहुँचता है, अपने डोमेन पर चलने वाले स्थिति पृष्ठों के listener भी। केवल अपग्रेड करना ही उसे ठीक करता है।

## क्रिप्टोग्राफ़ी और FIPS 140

OneUptime की इमेज FIPS 140-सत्यापित बिल्ड नहीं हैं। उसकी सेवाएँ उन्हीं क्रिप्टोग्राफ़िक लाइब्रेरी के साथ बनी हैं जिन्हें वे इस्तेमाल करती हैं, जैसे OpenSSL और AWS-LC, और इनमें से कोई भी FIPS 140-सत्यापित मॉड्यूल नहीं है। PostgreSQL, ClickHouse और Valkey अपनी क्रिप्टोग्राफ़िक लाइब्रेरी इस्तेमाल करते हैं। अपने नोड FIPS मोड में चलाने से यह नहीं बदलता कि कंटेनर के अंदर क्या चलता है।

जहाँ FIPS 140-सत्यापित क्रिप्टोग्राफ़ी ज़रूरी है:

- क्लस्टर के बाहर से आने वाले TLS को ऐसे लोड बैलेंसर या इनग्रेस कंट्रोलर पर समाप्त करें जो सत्यापित मॉड्यूल इस्तेमाल करता है, और क्लस्टर का आंतरिक नेटवर्क अपनी सीमा के भीतर रखें।
- डेटाबेस के वॉल्यूम अपने स्टोरेज प्लेटफ़ॉर्म के सत्यापित मॉड्यूल से एन्क्रिप्ट करें।
- अपनी आवश्यकताओं के बारे में [OneUptime](mailto:sales@oneuptime.com) से बात करें।

### पोस्ट-क्वांटम क्रिप्टोग्राफ़ी (TLS 1.3 हाइब्रिड कुंजी विनिमय)

जब OneUptime का nginx इनग्रेस TLS समाप्त करता है (कस्टम डोमेन पर स्थिति पृष्ठों के लिए, या `PROVISION_SSL=true` / `SSL_CERTIFICATE_FILE` के साथ आपके इंस्टॉल के पते के लिए), तो यह डिफ़ॉल्ट रूप से `TLSv1.2 TLSv1.3` का उपयोग करता है और पारंपरिक ECDHE फ़ॉलबैक से पहले पोस्ट-क्वांटम हाइब्रिड ML-KEM कुंजी-विनिमय समूहों को प्राथमिकता देता है:

- **डिफ़ॉल्ट हाइब्रिड समूह:** `X25519MLKEM768`, `SecP256r1MLKEM768`, और `SecP384r1MLKEM1024` (पारंपरिक X25519 / NIST P-256 / P-384 के साथ NIST FIPS 203 ML-KEM), और उन क्लाइंट्स के लिए `X25519`, `prime256v1`, `secp384r1`, तथा `secp521r1` पर स्वचालित फ़ॉलबैक जो हाइब्रिड समूहों की घोषणा नहीं करते।
- **सख्त TLS 1.3 या कस्टम समूह:** TLS 1.2 को अस्वीकार करने के लिए `NGINX_SSL_PROTOCOLS="TLSv1.3"` (Helm में `nginx.sslProtocols: "TLSv1.3"`) सेट करें, या OpenSSL समूह सूची को कस्टमाइज़ करने के लिए `NGINX_SSL_ECDH_CURVE` (Helm में `nginx.sslEcdhCurve`) ओवरराइड करें। पुराने प्रोटोकॉल (`TLSv1`, `TLSv1.1`, `SSLv3`) कभी स्वीकार नहीं किए जाते। The ingress offers only the groups the OpenSSL its nginx links knows, in your order, and its log names any it left out, such as the ML-KEM groups before OpenSSL 3.5, or a typo: with none it knows, it offers `auto`, OpenSSL's own choice.
- **अवलोकनीयता और सत्यापन:** इनग्रेस एक्सेस लॉग की हर HTTPS पंक्ति `tls_proto`, `tls_cipher`, और `tls_group` (`$ssl_curve`) रिकॉर्ड करती है, जिससे आप ऑडिट कर सकते हैं कि कितना ट्रैफ़िक पारंपरिक ECDHE के बजाय हाइब्रिड ML-KEM तय करता है। आप OpenSSL 3.5+ के साथ लाइव एंडपॉइंट का परीक्षण भी कर सकते हैं:

```bash
openssl s_client -connect oneuptime.example.com:443 -tls1_3 -groups X25519MLKEM768 </dev/null 2>&1 | grep -E 'Protocol|Cipher|Negotiated TLS1\.3 group'
```

यह TLS 1.3 कुंजी समझौते को हार्वेस्ट-नाउ, डिक्रिप्ट-लेटर संग्रह से बचाता है। सार्वजनिक CA और ब्राउज़र द्वारा पोस्ट-क्वांटम हस्ताक्षरों के मानकीकरण तक X.509 सर्वर प्रमाणपत्र पारंपरिक (ECDSA/RSA) बने रहते हैं, और ऊपर दिया गया FIPS 140 नोट अभी भी लागू होता है।

## चेकलिस्ट

| आवश्यकता | कहाँ पूरी होती है |
| --- | --- |
| कंटेनर root के बिना, विशेषाधिकार वृद्धि के बिना, हटाई गई capabilities के साथ चलते हैं | Helm चार्ट के डिफ़ॉल्ट, और डेटाबेस, प्रोब और ग्लोबल Runner के लिए `platform.preset: restricted` |
| ऐसे कोई आउटबाउंड कनेक्शन नहीं जिनकी ज़रूरत न हो | एयर-गैप्ड वैल्यू, और आपकी नेटवर्क नीतियाँ |
| एन्क्रिप्टेड ट्रांसपोर्ट | आपके लोड बैलेंसर या इनग्रेस पर TLS |
| केंद्रीय साइन-इन, बहु-कारक प्रमाणीकरण | **साइन इन के लिए SSO अनिवार्य करें** के साथ SSO, आपके पहचान प्रदाता के कारक |
| खाते का जीवनचक्र | आपके पहचान प्रदाता से SCIM |
| सत्र की सीमाएँ | सत्र की अवधि |
| छेड़छाड़-रोधी ऑडिट ट्रेल, केंद्रीय रूप से रखा गया | ऑडिट लॉग और ऑडिट लॉग एक्सपोर्ट |
| ज्ञात स्रोत से सॉफ़्टवेयर | इमेज और चार्ट के हस्ताक्षर, SBOM, कमज़ोरी रिपोर्ट |
| पढ़ी जा सकने वाली फ़ाइलों से बाहर रखे गए सीक्रेट | केवल मालिक द्वारा पढ़ा जा सकने वाला `config.env`; Docker सीक्रेट या CSI सीक्रेट वॉल्यूम के साथ `NAME_FILE` सेटिंग्स |
| FIPS 140-सत्यापित क्रिप्टोग्राफ़ी | आपका लोड बैलेंसर, इनग्रेस और स्टोरेज, जैसा ऊपर है |

## अगले कदम

:::cards
- [NIST SP 800-53 कंट्रोल मैपिंग](/docs/self-hosted/nist-800-53): हर कंट्रोल फ़ैमिली, OneUptime क्या कवर करता है, और क्या आपके ज़िम्मे रहता है।
- [सप्लाई चेन सुरक्षा](/docs/self-hosted/supply-chain-security): हर इमेज और चार्ट को चलने से पहले जाँचें।
- [एयर-गैप्ड इंस्टॉलेशन](/docs/installation/air-gapped): किसी रिलीज़ को बिना इंटरनेट वाले नेटवर्क में ले जाएँ।
:::
