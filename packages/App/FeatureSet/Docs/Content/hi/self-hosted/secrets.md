# सीक्रेट

सेल्फ़-होस्टेड OneUptime अपने सहेजे क्रेडेंशियल एक कुंजी, `ENCRYPTION_SECRET`, से एन्क्रिप्ट करके रखता है। इसकी एक कॉपी अपने बैकअप के साथ रखें: इसके बिना रीस्टोर किया गया बैकअप अपने हर क्रेडेंशियल को खाली पढ़ता है। यह पेज किसी इंस्टॉलेशन के हर सीक्रेट को सूचीबद्ध करता है: वह किसकी रक्षा करता है, उसे बदलने से क्या टूटता है, और उसे कैसे बदलें।

:::cards
- [ENCRYPTION_SECRET](#encryption_secret): यह किसकी रक्षा करता है, और कहाँ सेट होता है।
- [OneUptime इसे कैसे जाँचता है](#oneuptime-इसे-कैसे-जाँचता-है): डेटाबेस में एक ज्ञात टेक्स्ट, जो हर शुरुआत पर पढ़ा जाता है।
- [जब यह मेल नहीं खाता](#जब-encryption_secret-डेटाबेस-से-मेल-नहीं-खाता): इसे वापस उस मान पर सेट करें जिससे डेटा लिखा गया था।
- [ENCRYPTION_SECRET रोटेट करें](#encryption_secret-रोटेट-करें): Docker Compose पर एक कमांड, Kubernetes पर एक Job।
- [बाकी सीक्रेट](#बाकी-सीक्रेट): क्लस्टर कुंजी, प्रोब और Runner कुंजियाँ, डेटास्टोर पासवर्ड, VAPID और Let's Encrypt कुंजियाँ।
:::

## ENCRYPTION_SECRET

`ENCRYPTION_SECRET` हर उस क्रेडेंशियल को एन्क्रिप्ट करता है जिसे OneUptime सहेजता है: सर्वर की SMTP, Twilio और ईमेल प्रदाता सेटिंग्स, सिंगल साइन-ऑन क्लाइंट सीक्रेट, मॉनिटर सीक्रेट, वर्कफ़्लो वेरिएबल, इंटीग्रेशन टोकन और उन प्रमाणपत्रों की निजी कुंजियाँ जो OneUptime को Let's Encrypt से मिलते हैं। यह हर पासवर्ड हैश की कुंजी भी है, और उस हैश की भी जिससे हर API, प्रोब, Runner, एजेंट और इंजेशन कुंजी खोजी जाती है।

| इंस्टॉलेशन | यह कहाँ सेट होता है |
| --- | --- |
| Docker Compose | `config.env` में `ENCRYPTION_SECRET`। नए इंस्टॉलेशन पर `npm start` इसे एक रैंडम मान देता है। |
| Kubernetes | आपकी Helm वैल्यू में `encryptionSecret`, या चार्ट के बनाए `<release>-secrets` Secret की `encryption-secret` कुंजी, या आपके अपने Secret के लिए `externalSecrets.encryptionSecret`। |

क्रेडेंशियल सहेजने वाले इंस्टॉलेशन पर इसे केवल मान बदलकर कभी न बदलें: तब उनमें से हर एक खाली पढ़ा जाता है। इसके बजाय [इसे रोटेट करें](#encryption_secret-रोटेट-करें)।

## OneUptime इसे कैसे जाँचता है

डेटाबेस एक ज्ञात टेक्स्ट रखता है, जो OneUptime के पहली बार शुरू होने पर `ENCRYPTION_SECRET` से एन्क्रिप्ट किया जाता है। हर शुरुआत उसे एक डिक्रिप्शन से पढ़ती है:

- **डिक्रिप्ट हो जाता है**: कहने को कुछ नहीं।
- **नहीं होता**: OneUptime शुरू नहीं होता, इसलिए गलत कुंजी से कुछ नहीं लिखा जाता। उसका लॉग एक पंक्ति में कारण बताता है, `OFF` को छोड़कर किसी भी `LOG_LEVEL` पर, और `npm run doctor` और `diagnose.sh` भी।

जिस इंस्टॉलेशन ने इस जाँच से पहले की कोई रिलीज़ चलाई थी, उसके पास अभी कोई ज्ञात टेक्स्ट नहीं होता। उसकी पहली शुरुआत इसके बजाय उसके सहेजे क्रेडेंशियल का एक नमूना पढ़ती है, और ज्ञात टेक्स्ट तभी लिखती है जब उनमें से हर एक `ENCRYPTION_SECRET` से डिक्रिप्ट हो जाए। जब ऐसा नहीं होता, तो Admin Dashboard का **OneUptime स्वास्थ्य** पेज और लॉग बताते हैं कि `ENCRYPTION_SECRET` सही कुंजी नहीं है, और OneUptime फिर भी शुरू हो जाता है।

`npm run restore` कुछ भी बदलने से पहले बैकअप को इसी तरह जाँचता है, और Enterprise Edition का रीस्टोर किसी दूसरे `ENCRYPTION_SECRET` से बने बैकअप को रीस्टोर करने से पहले आपसे एक बॉक्स चुनने को कहता है।

## जब ENCRYPTION_SECRET डेटाबेस से मेल नहीं खाता

OneUptime कहता है:

> ENCRYPTION_SECRET वह कुंजी नहीं है जिससे यह डेटाबेस एन्क्रिप्ट किया गया था: सहेजे गए क्रेडेंशियल खाली पढ़े जाते हैं, पासवर्ड से साइन-इन विफल होते हैं, और API, प्रोब और इंजेशन कुंजियाँ मेल नहीं खातीं।

ऐसा तब होता है जब डेटा लिखे जाने के बाद `ENCRYPTION_SECRET` बदल गया हो: नए `config.env` के साथ नए सर्वर पर स्थानांतरण, किसी दूसरे इंस्टॉलेशन पर रीस्टोर किया गया बैकअप, Helm का ऐसा रीइंस्टॉल जिसने नया `<release>-secrets` Secret बनाया, या टाइपिंग की कोई गलती।

:::steps
### वह मान ढूँढें जिससे डेटा लिखा गया था

अपने `config.env` के बैकअप में, अपने सीक्रेट स्टोर में, या डेटा लिखने वाली रिलीज़ के Secret में देखें:

```bash
kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d
```

[स्टैंडअलोन त्वरित शुरुआत](/docs/installation/docker-compose#स्टैंडअलोन-त्वरित-शुरुआत-न-क्लोन-न-nodejs) पर, उसकी `.env` के अपने बैकअप में देखें, अगर उसने `ENCRYPTION_SECRET` सेट किया था, या `oneuptime-secrets.tar` में, जो `server-secrets` वॉल्यूम का [उसका बैकअप](/docs/installation/docker-compose#त्वरित-शुरुआत-का-बैकअप-लें) है, जहाँ त्वरित शुरुआत कुंजी रखती है। यह उसे बैकअप से प्रिंट करता है:

```bash
tar -x -O -f oneuptime-secrets.tar oneuptime-secrets/ENCRYPTION_SECRET
```

### ENCRYPTION_SECRET को वापस उस पर सेट करें

Docker Compose के साथ, इसे `config.env` में रखें और `npm start` चलाएँ। Kubernetes के साथ, `encryptionSecret` (या चार्ट को दिया गया आपका Secret) इस पर सेट करें और `helm upgrade` चलाएँ। जब `ENCRYPTION_SECRET_FILE` किसी फ़ाइल का नाम देता है, तो OneUptime कुंजी उसकी जगह उस फ़ाइल से पढ़ता है, और केवल शुरू होते समय: मान उस फ़ाइल में रखें, या उस सीक्रेट स्टोर में जिससे वह फ़ाइल आती है, फिर OneUptime को रीस्टार्ट करें (`npm start`, या `kubectl rollout restart deployment -n <namespace>`)।

स्टैंडअलोन त्वरित शुरुआत पर, उसे `compose.quickstart.yml` के पास वाली `.env` में `ENCRYPTION_SECRET` में रखें और `docker compose -f compose.quickstart.yml up -d --force-recreate app ingress` चलाएँ: उसका `init-secrets` OneUptime के शुरू होने से पहले उसे `server-secrets` वॉल्यूम में लिख देता है।
:::

उस मान के बिना, सहेजे गए क्रेडेंशियल वापस पढ़े नहीं जा सकते। फिर भी OneUptime को उसकी मौजूदा कुंजी से शुरू करने के लिए, `ALLOW_ENCRYPTION_SECRET_MISMATCH=true` सेट करें: Docker Compose के साथ `config.env` में, या Kubernetes के साथ चार्ट के `extraEnv` में:

```yaml title="values.yaml"
extraEnv:
  - name: ALLOW_ENCRYPTION_SECRET_MISMATCH
    value: "true"
```

स्टैंडअलोन त्वरित शुरुआत पर, `compose.quickstart.yml` के पास वाली `.env` में `ALLOW_ENCRYPTION_SECRET_MISMATCH=true` सेट करें, फिर `docker compose -f compose.quickstart.yml up -d` चलाएँ।

तब OneUptime शुरू होता है, हर शुरुआत पर बताता है कि कुंजी मेल नहीं खाती, और तब से जो लिखता है उसे अपनी मौजूदा कुंजी से एन्क्रिप्ट करता है। हर सहेजा गया क्रेडेंशियल फिर से दर्ज करें, और नई API, प्रोब और इंजेशन कुंजियाँ बनाएँ। `ENCRYPTION_SECRET` सही होते ही यह सेटिंग हटा दें: दो कुंजियों से एन्क्रिप्ट मानों का मिश्रण, केवल एक कुंजी से एन्क्रिप्ट मानों से ज़्यादा मुश्किल से रिकवर होता है। जब वह कुंजी हमेशा के लिए खो गई हो जिससे डेटा लिखा गया था, तो इसके बजाय एक सोचे-समझे कदम से इसे पूरा करें: OneUptime के पास जो कुंजी है, उसे डेटाबेस की कुंजी बनाएँ। यह कदम आपसे `adopt` टाइप करने को कहता है, उस कुंजी से डेटाबेस की कुंजी जाँच लिखता है, ताकि OneUptime हर शुरुआत पर फिर से उसकी जाँच करे, और सहेजे गए वे मान तालिका, कॉलम और पंक्ति के अनुसार सूचीबद्ध करता है जो अब भी उससे डिक्रिप्ट नहीं होते: यही वे क्रेडेंशियल हैं जिन्हें फिर से दर्ज करना है। फिर यह सेटिंग हटा दें, और **OneUptime स्वास्थ्य** का **एन्क्रिप्शन सीक्रेट** निष्कर्ष हट जाता है:

:::tabs
@tab Docker Compose
उस फ़ोल्डर से जिसमें OneUptime इंस्टॉल किया गया था, पहले देखें कि यह क्या सूचीबद्ध करता है, फिर कुंजी को डेटाबेस की कुंजी बनाएँ:

```bash
npm run adopt-encryption-secret
npm run adopt-encryption-secret -- --apply
```

फिर `config.env` से `ALLOW_ENCRYPTION_SECRET_MISMATCH` हटाएँ और `npm start` चलाएँ।
@tab Kubernetes
उस निष्कर्ष पर **ENCRYPTION_SECRET अपनाएँ** दबाएँ। बड़े डेटाबेस पर इसकी सूची 20 सेकंड के बाद रुक सकती है: किसी ऐप पॉड में ड्राई रन हर मान सूचीबद्ध करता है, और कुछ नहीं बदलता:

```bash
kubectl exec deploy/<release>-app -n <namespace> -- oneuptime adopt-encryption-secret --database-only
```

फिर `extraEnv` से `ALLOW_ENCRYPTION_SECRET_MISMATCH` हटाएँ और `helm upgrade` चलाएँ।
:::

स्टैंडअलोन त्वरित शुरुआत पर, उस निष्कर्ष पर **ENCRYPTION_SECRET अपनाएँ** दबाएँ, फिर `compose.quickstart.yml` के पास वाली `.env` से `ALLOW_ENCRYPTION_SECRET_MISMATCH` हटाएँ और `docker compose -f compose.quickstart.yml up -d` चलाएँ।

## ENCRYPTION_SECRET रोटेट करें

`ENCRYPTION_SECRET` को तब रोटेट करें जब वह अब भी वही प्लेसहोल्डर हो जो `config.example.env` में आता है, या जब उसके लीक होने की आशंका हो। रोटेशन OneUptime को नई कुंजी को `ENCRYPTION_SECRET` और पुरानी को `ENCRYPTION_SECRET_PREVIOUS` के रूप में लेकर चलाता है, फिर हर सहेजे गए मान को नई कुंजी से फिर से एन्क्रिप्ट करता है:

- जब तक `ENCRYPTION_SECRET_PREVIOUS` सेट है, OneUptime वह पढ़ता है जो किसी भी कुंजी ने एन्क्रिप्ट किया, और केवल नई कुंजी से लिखता है, इसलिए वह पूरे समय चलता रहता है, और इस बीच रीस्टार्ट हुआ पॉड सब कुछ पढ़ता है।
- हर सहेजा गया क्रेडेंशियल उस कुंजी से डिक्रिप्ट किया जाता है जिसने उसे लिखा, और फिर से एन्क्रिप्ट किया जाता है, टेबल दर टेबल, छोटे बैच में। प्रोब, Runner, एजेंट, इंजेशन, मॉनिटर और वर्कफ़्लो कुंजियों के लुकअप हैश खुद कुंजियों से फिर से बनाए जाते हैं, इसलिए वे काम करती रहती हैं।
- पासवर्ड, API कुंजियाँ, मास्टर API कुंजी, SCIM bearer टोकन और ब्लॉकलिस्ट फ़ीड सीक्रेट केवल कुंजी के हैश के रूप में रखे जाते हैं, अपने टेक्स्ट के रूप में कभी नहीं, इसलिए उन्हें फिर से एन्क्रिप्ट नहीं किया जा सकता। जब तक `ENCRYPTION_SECRET_PREVIOUS` सेट है, हर एक काम करता रहता है, और पहली बार इस्तेमाल होने पर नई कुंजी से फिर से हैश किया जाता है।
- हर उपयोगकर्ता साइन आउट हो जाता है, क्योंकि साइन-इन टोकन `ENCRYPTION_SECRET` से साइन किए जाते हैं, और हर दो-कारक बैकअप कोड काम करना बंद कर देता है: उपयोगकर्ता फिर से साइन इन करते हैं और नए बैकअप कोड बनाते हैं। पहले से भेजे गए पासवर्ड रीसेट और सत्यापन लिंक भी काम करना बंद कर देते हैं।
- अपवाद, सुरक्षा डिटेक्शन और निजी घटनाओं और अलर्ट से खुलने वाले एपिसोड `ENCRYPTION_SECRET` से बने फ़िंगरप्रिंट से समूहित होते हैं: रोटेशन के बाद आने वाले, पहले के समूहों में जुड़ने के बजाय नए समूह शुरू करते हैं। किसी अंतिम उपयोगकर्ता के सेशन रीप्ले की खोज रोटेशन से पहले रिकॉर्ड हुए सेशन तभी तक ढूँढती है जब तक `ENCRYPTION_SECRET_PREVIOUS` सेट है। उपयोगकर्ता के हिसाब से मिटाने का अनुरोध उस व्यक्ति के रोटेशन से पहले और बाद के सेशन मिटाता है, चाहे वह उसकी कोई भी कुंजी बताए।
- रोटेशन से पहले बने बैकअप केवल पुरानी कुंजी से रीस्टोर होते हैं। इसे उनके साथ रखें।

ड्राई रन कुछ नहीं बदलता: यह एन्क्रिप्टेड मान रखने वाली पंक्तियाँ गिनता है, जाँचता है कि उनका एक नमूना पुरानी कुंजी से डिक्रिप्ट होता है, और उन API कुंजियों और SCIM टोकन को सूचीबद्ध करता है जो अभी फिर से हैश नहीं हुए, और यह भी कि रोटेशन के बाद से कितने उपयोगकर्ताओं ने साइन इन नहीं किया। जो रोटेशन किसी भी कारण से बीच में रुक जाए, उसे उसी तरह फिर से चलाया जाता है, और वह वहीं से आगे बढ़ता है जहाँ रुका था: जो वह पहले ही फिर से एन्क्रिप्ट कर चुका है, वह नई कुंजी से पढ़ा जाता है और जैसा है वैसा छोड़ दिया जाता है।

:::tabs
@tab Docker Compose
:::steps
### देखें कि रोटेशन क्या करता है

उस फ़ोल्डर से जिसमें OneUptime इंस्टॉल किया गया था:

```bash
npm run rotate-encryption-secret
```

जब `ENCRYPTION_SECRET` वह कुंजी नहीं है जिससे डेटाबेस एन्क्रिप्ट किया गया था, तो यह कुछ भी बदले बिना रुक जाता है।

### एक कमांड से रोटेट करें

```bash
npm run rotate-encryption-secret -- --apply
```

यह शुरू करने से पहले पूछता है। फिर यह `config.env` की एक कॉपी उसके बगल में बनाता है, `ENCRYPTION_SECRET` को एक नया रैंडम मान और `ENCRYPTION_SECRET_PREVIOUS` को पुराना मान देता है, दोनों के साथ OneUptime को रीस्टार्ट करता है, और हर सहेजे गए मान को नई कुंजी से फिर से एन्क्रिप्ट करता है।

जब `ENCRYPTION_SECRET` किसी फ़ाइल (`ENCRYPTION_SECRET_FILE`) से पढ़ा जाता है, तो `npm run rotate-encryption-secret -- --apply` कुछ नहीं बदलता और वे चरण प्रिंट करता है जिनसे उसे कोई भी कुंजी `config.env` में रखे बिना रोटेट किया जाता है: मौजूदा कुंजी को एक दूसरी सीक्रेट फ़ाइल में कॉपी करें, उसे ऐप के लिए माउंट करें, `config.env` में `ENCRYPTION_SECRET_PREVIOUS_FILE` को उसके पाथ पर सेट करें, जिस फ़ाइल का नाम `ENCRYPTION_SECRET_FILE` बताता है उसमें एक नई कुंजी (`openssl rand -hex 32`) रखें, फिर `npm run rotate-encryption-secret -- --apply` दोबारा चलाएँ। जब रोटेशन के पास फिर से हैश करने के लिए कोई API कुंजी या SCIM टोकन न बचे, तो `config.env` से `ENCRYPTION_SECRET_PREVIOUS_FILE` हटाएँ, पुरानी कुंजी की फ़ाइल हटाएँ, और `npm start` चलाएँ।

### config.env से पुरानी कुंजी हटाएँ

समय-समय पर `npm run rotate-encryption-secret` फिर से चलाएँ। जब यह फिर से हैश करने के लिए कोई API कुंजी या SCIM टोकन सूचीबद्ध न करे, या आप उसकी सूचीबद्ध कुंजियों और टोकन के लिए नए बना चुके हों, तो `config.env` से `ENCRYPTION_SECRET_PREVIOUS` हटाएँ और `npm start` चलाएँ। जिस उपयोगकर्ता ने तब तक साइन इन नहीं किया था, वह अपना पासवर्ड रीसेट करने के बाद साइन इन करता है। जब तक रोटेशन पूरा नहीं होता, OneUptime पुरानी कुंजी के बिना शुरू नहीं होता: उसे वापस रखें और रोटेशन फिर से चलाएँ।
:::
@tab Kubernetes
:::steps
### पुरानी कुंजी को एक Secret में रखें

रिलीज़ जिस मान के साथ चलती है, उसे एक अलग Secret में कॉपी करें। चार्ट के अपने Secret के साथ:

```bash
kubectl create secret generic oneuptime-encryption-secret-previous -n <namespace> \
  --from-literal=encryption-secret="$(kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d)"
```

जब कुंजी उस फ़ाइल में हो जिसका नाम `ENCRYPTION_SECRET_FILE` बताता है (जैसे किसी Secrets Store CSI वॉल्यूम से माउंट की गई), तो आपको पुरानी कुंजी को Kubernetes Secret में कॉपी करने की ज़रूरत नहीं है: पुरानी कुंजी को उसी सीक्रेट स्टोर की एक दूसरी फ़ाइल (जैसे `/mnt/secrets/encryption-secret-previous`) में रखें, और अगले चरण में `encryptionSecretRotation.previousSecret.file` को उस पर सेट करें।

### पॉड को दोनों कुंजियों के साथ चलाएँ

नई कुंजी सेट करें (`encryptionSecret`, या वह Secret जिसका नाम `externalSecrets.encryptionSecret` बताता है), पुरानी कुंजी वाले Secret का नाम दें, और अपग्रेड करें:

```yaml title="values.yaml"
encryptionSecret: <the new key, from openssl rand -hex 32>
encryptionSecretRotation:
  previousSecret:
    existingSecret:
      name: oneuptime-encryption-secret-previous
      passwordKey: encryption-secret
```

हर पॉड के नई रिलीज़ चलाने तक प्रतीक्षा करें: जो पॉड अब भी केवल पुरानी कुंजी के साथ चलता है, वह ऐसे मान लिखता है जिन्हें रोटेशन को फिर से ढूँढना पड़ता है।

जब कुंजी किसी फ़ाइल में हो, जिसे `encryptionSecret` पर प्राथमिकता मिलती है, तो `encryptionSecret` को वैसा ही रहने दें: `encryptionSecretRotation.previousSecret.file` को पुरानी कुंजी वाली माउंट की गई फ़ाइल पर सेट करें (जो `ENCRYPTION_SECRET_PREVIOUS_FILE` सेट करता है और पुरानी कुंजी को Kubernetes Secrets से बाहर रखता है), अपग्रेड करें, और हर पॉड के नई रिलीज़ चलाने तक प्रतीक्षा करें। फिर नई कुंजी को फ़ाइल के सीक्रेट स्टोर में रखें, और पॉड रीस्टार्ट करें, जो फ़ाइल को केवल शुरू होते समय पढ़ते हैं: `kubectl rollout restart deployment -n <namespace>`। रोटेशन Job पूरे चार्ट के वही वॉल्यूम माउंट करता है और दोनों फ़ाइलें पढ़ता है:

```yaml title="values.yaml"
encryptionSecretRotation:
  previousSecret:
    file: /mnt/secrets/encryption-secret-previous
```

### रोटेशन Job चलाएँ

`encryptionSecretRotation.runJob: true` के साथ एक बार और अपग्रेड करें। `<release>-rotate-encryption-secret-<revision>` Job हर सहेजे गए मान को नई कुंजी से फिर से एन्क्रिप्ट करता है। उसका लॉग बताता है कि उसने क्या किया, और उन API कुंजियों और SCIM टोकन को सूचीबद्ध करता है जो अभी फिर से हैश नहीं हुए:

```bash
kubectl logs job/<release>-rotate-encryption-secret-<revision> -n <namespace>
```

जब यह विफल हो, तो इसे फिर से चलाने के लिए फिर से अपग्रेड करें: यह वहीं से आगे बढ़ता है जहाँ रुका था।

### रिलीज़ से पुरानी कुंजी हटाएँ

जब Job का लॉग, या उसका कोई बाद का रन, फिर से हैश करने के लिए कोई API कुंजी या SCIM टोकन सूचीबद्ध न करे, तो `runJob` को वापस `false` पर सेट करें, `encryptionSecretRotation.previousSecret` खाली करें, और अपग्रेड करें। जब तक रोटेशन पूरा नहीं होता, पॉड पुरानी कुंजी के बिना शुरू नहीं होते।
:::
:::

## बाकी सीक्रेट

इनमें से कोई भी OneUptime के सहेजे डेटा को एन्क्रिप्ट नहीं करता, इसलिए हर एक को केवल सेटिंग से बदला जा सकता है, बताई गई कीमत पर।

जब तक `ONEUPTIME_SECRET` या `REGISTER_PROBE_KEY` सेट नहीं है या अब भी ऐसा मान है जो OneUptime रिपॉज़िटरी में आता है, या कोई डेटास्टोर पासवर्ड अब भी ऐसा मान रखता है, तब तक Admin Dashboard का **OneUptime स्वास्थ्य** पेज यह बताता है, सेटिंग का नाम लेकर, उसका मान कभी नहीं।

### ONEUPTIME_SECRET

वह क्लस्टर कुंजी जो OneUptime की अपनी सेवाएँ एक-दूसरे को दिखाती हैं। Docker Compose पर, `config.env` में नया मान सेट करें और `npm start` चलाएँ, जो हर कंटेनर को उसके साथ फिर से बनाता है। Kubernetes पर, `oneuptimeSecret` (या `externalSecrets.oneuptimeSecret`) सेट करें और अपग्रेड करें: जब तक हर पॉड नई रिलीज़ नहीं चलाता, पुराने और नए पॉड के बीच की कॉल अस्वीकार होती हैं।

### REGISTER_PROBE_KEY

वह कुंजी जो कोई प्रोब ग्लोबल प्रोब के रूप में रजिस्टर होने के लिए दिखाता है। पहले से रजिस्टर प्रोब काम करते रहते हैं। जो प्रोब आप इंस्टॉलेशन के बाहर चलाते हैं, वह तब से नए मान के साथ रजिस्टर होता है: उसे वहाँ भी सेट करें। Docker Compose पर, इसे `config.env` में सेट करें और `npm start` चलाएँ; Kubernetes पर, `registerProbeKey` (या `externalSecrets.registerProbeKey`) सेट करें और अपग्रेड करें।

### प्रोब और Runner कुंजियाँ

साथ आने वाले ग्लोबल प्रोब और Runner `GLOBAL_PROBE_1_KEY`, `GLOBAL_PROBE_2_KEY` और `GLOBAL_RUNNER_KEY` दिखाते हैं, और हर शुरुआत पर उनके साथ फिर से रजिस्टर होते हैं: `config.env` में नया मान सेट करें और `npm start` चलाएँ, मॉनिटरिंग में बिना किसी अंतराल के। किसी प्रोजेक्ट में जोड़े गए प्रोब या Runner के पास OneUptime की बनाई कुंजी होती है: प्रोब के पेज पर **प्रोब कुंजी रीसेट करें** बटन, या Runner के पेज पर **Runner कुंजी रीसेट करें** बटन, एक नई कुंजी बनाता है, जिसे आप फिर प्रोब या Runner को देते हैं। `ENCRYPTION_SECRET` को रोटेट करने पर ये सभी कुंजियाँ काम करती रहती हैं।

### डेटास्टोर पासवर्ड

`DATABASE_PASSWORD` PostgreSQL का पासवर्ड है, और PostgreSQL इसे केवल तब लेता है जब वह अपना डेटाबेस बनाता है: पहले PostgreSQL में पासवर्ड बदलें (`ALTER USER`), फिर वही मान `config.env` में सेट करें और `npm start` चलाएँ। Docker Compose के चलाए ClickHouse और Valkey हर शुरुआत पर `CLICKHOUSE_PASSWORD` और `VALKEY_PASSWORD` लेते हैं, इसलिए `config.env` में नया मान और `npm start` काफ़ी है, और ClickHouse अपना डेटा रखता है। जिस डेटास्टोर को OneUptime नहीं चलाता, उसे नया पासवर्ड पहले वहाँ मिलता है जहाँ उसे मैनेज किया जाता है, फिर OneUptime की सेटिंग्स या आपकी Helm वैल्यू में।

### VAPID कुंजियाँ

`VAPID_PUBLIC_KEY` और `VAPID_PRIVATE_KEY` (चार्ट की `vapid` वैल्यू) ब्राउज़र पुश सूचनाओं को साइन करते हैं। नई जोड़ी पुरानी जोड़ी से सब्सक्राइब हर ब्राउज़र को रोक देती है: उपयोगकर्ता ब्राउज़र सूचनाएँ फिर से चालू करते हैं। दोनों को एक साथ सेट करें, फिर `npm start` चलाएँ या अपग्रेड करें।

### Let's Encrypt खाता कुंजी

`LETS_ENCRYPT_ACCOUNT_KEY` (चार्ट की `letsEncrypt.accountKey`, या `letsEncrypt.existingSecret`) वह खाता है जिससे OneUptime कस्टम डोमेन के लिए प्रमाणपत्र ऑर्डर करता है। खाली छोड़ने पर, OneUptime एक कुंजी बनाता है और उसे `ENCRYPTION_SECRET` से एन्क्रिप्ट करके सहेजता है। नई कुंजी एक नया खाता है: पहले से जारी प्रमाणपत्र काम करते रहते हैं, और नवीनीकरण नए खाते से ऑर्डर किए जाते हैं।
