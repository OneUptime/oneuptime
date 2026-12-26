# स्टोरेज ऐरे मॉनिटर

स्टोरेज ऐरे मॉनिटर एक स्टोरेज ऐरे पर नज़र रखता है और आपको तब बताता है जब ऐरे खुद अलर्ट उठाता है, उसकी जगह खत्म होती है, वह धीमा होता है, हार्डवेयर या होस्ट पाथ खोता है, या रेप्लिकेशन में पीछे रह जाता है। यह Pure Storage FlashArray, Pure Storage FlashBlade और NetApp ONTAP (Amazon FSx for NetApp ONTAP समेत) के साथ काम करता है, और वे मेट्रिक्स पढ़ता है जो OneUptime Storage Array Agent इकट्ठा करता है: Pure की `purefa_*` और `purefb_*` सीरीज़, और वे `netapp_*` सीरीज़ जो NetApp Harvest किसी ONTAP क्लस्टर से पढ़ता है।

यह Dell PowerStore (`dell.powerstore`) के साथ भी काम करता है, Dell की `powerstore_*` सीरीज़ से।

यह Dell PowerScale (`dell.powerscale`) के साथ भी काम करता है, Dell की `powerscale_*` सीरीज़ से।

यह HPE 3PAR / Primera / Alletra (`hpe.3par`) के साथ भी काम करता है, HPE के Web Services API से पढ़ी जाने वाली OneUptime की `hpewsapi_*` सीरीज़ से।

यह HPE Alletra 6000 / Nimble (`hpe.nimble`) के साथ भी काम करता है, Nimble OS REST API से पढ़ी जाने वाली OneUptime की `hpenimble_*` सीरीज़ से।

:::cards
- [मॉनिटर बनाएँ](#स्टोरेज-ऐरे-मॉनिटर-बनाएँ): डैशबोर्ड में छह चरण।
- [टेम्पलेट](#पहले-से-बने-अलर्ट-टेम्पलेट): तैयार अलर्ट, हर वॉल्यूम, होस्ट, अप्लायंस या कंपोनेंट के लिए एक घटना।
- [Pure की सीरीज़ कैसे काम करती हैं](#pure-की-सीरीज़-का-ढाँचा): एक मेट्रिक नाम, कई आँकड़े। ONTAP की सीरीज़ का [अपना अलग सेक्शन है](#ontap-की-सीरीज़-का-ढाँचा)।
- [मेट्रिक्स](#इकट्ठा-किए-गए-मेट्रिक्स): हर सीरीज़ जिस पर मॉनिटर अलर्ट कर सकता है।
:::

## यह कैसे काम करता है

OneUptime Storage Array Agent ऐसी मशीन पर चलता है जो ऐरे के मैनेजमेंट इंटरफ़ेस तक पहुँच सकती है। यह केवल-पढ़ने वाले API टोकन से ऐरे के मेट्रिक्स पढ़ता है (PowerScale के मेट्रिक्स SNMP पर, केवल-पढ़ने वाली कम्युनिटी या SNMPv3 उपयोगकर्ता के साथ), उन पर ऐरे का नाम `storage.array.name` और उसका प्लेटफ़ॉर्म `storage.system` लेबल करता है, और उन्हें OTLP पर OneUptime को भेजता है। पहला डेटा ऐरे को पंजीकृत करता है।

Dell PowerMax (`dell.powermax`) को किसी एजेंट की ज़रूरत नहीं है: एक OneUptime प्रोब हर 5 मिनट में केवल-पढ़ने वाले खाते से Unisphere for PowerMax में लॉग इन करता है और उसके प्रबंधित हर ऐरे को उसी तरह भेजता है, जिसका नाम तब तक उसका Symmetrix ID रहता है जब तक आप उसे बदल नहीं देते ([Dell PowerMax](/docs/telemetry/storage-arrays#dell-powermax))। HPE 3PAR / Primera / Alletra (`hpe.3par`) WSAPI के ज़रिए `browse` उपयोगकर्ता के साथ ([HPE 3PAR / Primera / Alletra](/docs/telemetry/storage-arrays#hpe-3par-primera-alletra)) और HPE Alletra 6000 / Nimble (`hpe.nimble`) Nimble OS REST API के ज़रिए `guest` उपयोगकर्ता के साथ ([HPE Alletra 6000 / Nimble](/docs/telemetry/storage-arrays#hpe-alletra-6000-nimble)) इसी तरह काम करते हैं।

स्टोरेज ऐरे मॉनिटर एक ऐरे से जुड़ा होता है। हर मिनट वह उस ऐरे के मेट्रिक्स पर अपनी क्वेरी चलाता है और परिणाम की तुलना अपने मानदंड से करता है।

```mermaid title="स्टोरेज ऐरे से घटना तक"
flowchart TB
    subgraph site["आपका नेटवर्क"]
        direction LR
        array["FlashArray या FlashBlade"] --> agent["OneUptime Storage<br/>Array Agent"]
    end
    agent -->|"OTLP पर purefa और<br/>purefb मेट्रिक्स"| oneuptime["OneUptime"]
    oneuptime -->|"पहला डेटा"| registered["ऐरे पंजीकृत"]
    oneuptime --> monitor["स्टोरेज ऐरे मॉनिटर"]
    monitor -->|"हर मिनट"| criteria{"मानदंड पूरा?"}
    criteria -->|"हाँ"| incident["घटना या अलर्ट"]
    criteria -->|"नहीं"| online["मॉनिटर ऑनलाइन"]
```

## शुरू करने से पहले

- **Storage Array Agent इंस्टॉल करें**, ऐसी जगह जहाँ से वह HTTPS पर ऐरे तक पहुँच सके, ऐसे उपयोगकर्ता के API टोकन के साथ जिसके पास ऐरे की **readonly** भूमिका हो। [Storage Array Agent गाइड](/docs/telemetry/storage-arrays) उपयोगकर्ता, टोकन और इंस्टॉल को कवर करती है, `ONEUPTIME_URL`, `ONEUPTIME_INGESTION_KEY`, `STORAGE_ARRAY_NAME`, और ऐरे के पते और टोकन (`PURE_FA_ENDPOINT` और `PURE_FA_API_TOKEN`, या `PURE_FB_ENDPOINT` और `PURE_FB_API_TOKEN`) के ज़रिए, या ONTAP के लिए क्लस्टर के पते और एक केवल-पढ़ने वाले REST उपयोगकर्ता (`NETAPP_ONTAP_ENDPOINT`, `NETAPP_ONTAP_USERNAME` और `NETAPP_ONTAP_PASSWORD`) के ज़रिए।
- **जाँचें कि ऐरे पंजीकृत है।** पहली स्क्रेप के लगभग एक मिनट बाद यह एजेंट के `STORAGE_ARRAY_NAME` के नाम से **उत्पाद → बुनियादी ढांचा → स्टोरेज ऐरे → सभी स्टोरेज ऐरे** के अंतर्गत दिखता है।
- **Dell PowerMax, HPE 3PAR / Primera / Alletra या HPE Alletra 6000 / Nimble के लिए**, इसके बजाय सर्वर या ऐरे को **उत्पाद → बुनियादी ढांचा → स्टोरेज ऐरे → कनेक्शन** के अंतर्गत कनेक्ट करें, जैसा [Dell PowerMax](/docs/telemetry/storage-arrays#dell-powermax), [HPE 3PAR / Primera / Alletra](/docs/telemetry/storage-arrays#hpe-3par-primera-alletra) और [HPE Alletra 6000 / Nimble](/docs/telemetry/storage-arrays#hpe-alletra-6000-nimble) समझाते हैं।

## स्टोरेज ऐरे मॉनिटर बनाएँ

:::steps
### नया मॉनिटर शुरू करें

**मॉनिटर** पर जाएँ और **मॉनिटर बनाएं** पर क्लिक करें।

### स्टोरेज ऐरे चुनें

**मॉनिटर प्रकार** में **और मॉनिटर प्रकार** पर क्लिक करें और **बुनियादी ढांचा** के अंतर्गत **स्टोरेज ऐरे** चुनें, या खोज बॉक्स में `storage` टाइप करें। एक **नाम** दर्ज करें - यह घटना और अलर्ट के शीर्षकों में उपयोग होता है - और **अगला** पर क्लिक करें।

### ऐरे चुनें

**Storage Array Monitor Configuration** के अंतर्गत, **स्टोरेज ऐरे** से ऐरे चुनें। हर वह ऐरे जिसने डेटा भेजा है, सूची में है। उसका प्लेटफ़ॉर्म तय करता है कि फ़ॉर्म कौन से मेट्रिक्स और टेम्पलेट देता है। चुनने के बाद, फ़ील्ड के नीचे एक पंक्ति बताती है कि डेटा आ रहा है या नहीं। **स्टोरेज ऐरे जोड़ें** आपकी कुंजियों से भरे सेटअप चरण खोलता है, जो पहले डेटा की प्रतीक्षा करते हैं।

### क्या देखना है चुनें

नया मॉनिटर **किस पर अलर्ट करना है** के अंतर्गत **Array Stopped Reporting** से शुरू होता है। कुछ और देखने के लिए:

- **बदलें** - कोई दूसरा [टेम्पलेट](#पहले-से-बने-अलर्ट-टेम्पलेट) चुनें। यह मेट्रिक, लेबल फ़िल्टर, एकत्रीकरण, समय सीमा और थ्रेशोल्ड सेट करता है, और नीचे के मानदंड को अपने मानदंड से बदल देता है। आप फिर भी **समय सीमा** बदल सकते हैं।
- **Custom Metric** (**और फ़ील्ड** के अंतर्गत) - **Storage Array Metric** से एक मेट्रिक चुनें, फिर **एकत्रीकरण** और **समय सीमा** सेट करें। [फ़िल्टर](#मॉनिटर-सेटिंग्स) इसे एक वॉल्यूम, होस्ट, पॉड, कंपोनेंट, फ़ाइल सिस्टम या बकेट तक सीमित करते हैं।
- **उन्नत** (**और फ़ील्ड** के अंतर्गत) - **मेट्रिक्स चुनें** के अंतर्गत खुद क्वेरी और सूत्र बनाएँ, उदाहरण के लिए उपयोग की गई क्षमता को `purefa_array_space_bytes` को `space=capacity` पर फ़िल्टर करके, उसी मेट्रिक को `space=empty` पर फ़िल्टर करके घटाकर। हर ऑब्जेक्ट को अलग से आँकने के लिए किसी ऑब्जेक्ट के लेबल से **इसके अनुसार समूहित करें** करें।

### मानदंड जाँचें

**मानदंड** के अंतर्गत हर मानदंड खोलें और उसके **मेट्रिक**, **एकत्रीकरण**, **शर्त** और **सीमा** जाँचें। टेम्पलेट इन्हें भरता है। **Custom Metric** या **उन्नत** के साथ, मॉनिटर [डिफ़ॉल्ट मानदंड](#डिफ़ॉल्ट-मानदंड) से शुरू होता है, जो केवल मेट्रिक के डेटा न भेजने को देखता है, इसलिए अपना थ्रेशोल्ड सेट करें।

### मॉनिटर बनाएँ

**मॉनिटर बनाएं** पर क्लिक करें। OneUptime मॉनिटर का पेज खोलता है और हर मिनट उसका मूल्यांकन करता है। उसके उठाए घटनाएँ और अलर्ट ऐरे के **घटनाएं** और **अलर्ट** पेज पर भी सूचीबद्ध होते हैं।
:::

> [!TIP]
> एक साथ कई टेम्पलेट सेट करने के लिए, **उत्पाद → बुनियादी ढांचा → स्टोरेज ऐरे** से ऐरे खोलें और **सुझाव** पर जाएँ। जो टेम्पलेट चाहिए वे चुनें, चुनें कि किसे पेज किया जाए, और OneUptime हर टेम्पलेट के लिए एक मॉनिटर बनाता है।

## मॉनिटर सेटिंग्स

| फ़ील्ड | टैब | यह क्या करता है |
| --- | --- | --- |
| **स्टोरेज ऐरे** | सभी | ज़रूरी। हर क्वेरी को `resource.storage.array.name` तक सीमित करता है, इसलिए दो ऐरे जिनमें दोनों में `vol-01` नाम का वॉल्यूम है, कभी आपस में नहीं मिलते। |
| **वॉल्यूम** | Custom Metric, उन्नत | एक वॉल्यूम: FlashArray पर `name` लेबल से, जैसे `vol-db-01` (पॉड या वॉल्यूम समूह में वॉल्यूम का नाम `pod::volume` या `group/volume` होता है); ONTAP पर `volume` लेबल से, जो दो SVM में एक जैसा हो सकता है; PowerMax पर `volume` लेबल से, यानी उसकी डिवाइस ID, जैसे `00847`; HPE 3PAR / Primera / Alletra और HPE Alletra 6000 / Nimble पर `volume` लेबल से। |
| **होस्ट** | Custom Metric, उन्नत | FlashArray, HPE 3PAR / Primera / Alletra और HPE Alletra 6000 / Nimble। एक होस्ट या इनिशिएटर समूह जैसा ऐरे उसे जानता है, `host` लेबल से, जैसे `esxi-01`। |
| **पॉड** | Custom Metric, उन्नत | केवल FlashArray। एक ActiveCluster या ActiveDR पॉड, `name` लेबल से, या रेप्लिका लिंक सीरीज़ पर `local_pod` से। |
| **हार्डवेयर कंपोनेंट** | Custom Metric, उन्नत | एक हार्डवेयर कंपोनेंट, जैसे `CH0.BAY1` या `CT0`: FlashArray पर `component_name` लेबल, FlashBlade पर `name`, ONTAP पर वह लेबल जिससे उसकी सीरीज़ उसे नाम देती है (`node`, `disk`, `shelf` या `port`), और PowerMax पर `component` (कोई डायरेक्टर जैसे `FA-1D` या कोई पोर्ट जैसे `FA-1D:4`), HPE 3PAR / Primera / Alletra (कोई नोड, भौतिक ड्राइव या `node:slot:port` पोर्ट) और HPE Alletra 6000 / Nimble (कोई कंट्रोलर, भौतिक ड्राइव, शेल्फ़ या पोर्ट)। PowerScale पर `node` लेबल से एक नोड, जैसे `ps-prod-2`। |
| **फ़ाइल सिस्टम** | Custom Metric, उन्नत | FlashBlade और PowerScale। FlashBlade पर एक फ़ाइल सिस्टम `name` लेबल से; PowerScale पर एक कोटा `quota` लेबल से, जैसे `/ifs/data/home`। |
| **बकेट** | Custom Metric, उन्नत | केवल FlashBlade। एक ऑब्जेक्ट स्टोर बकेट, `name` लेबल से। |
| **Storage Array Metric** | Custom Metric | [कैटलॉग](#इकट्ठा-किए-गए-मेट्रिक्स) से एक मेट्रिक। फ़ॉर्म वह लेबल फ़िल्टर जोड़ता है जो उसे उसका अर्थ देता है, और उसे उस ऑब्जेक्ट से समूहित करता है जिसका वह वर्णन करता है, इसलिए हर वॉल्यूम, होस्ट या कंपोनेंट को अलग से आँका जाता है। |
| **एकत्रीकरण** | Custom Metric | सैंपल कैसे मिलाए जाते हैं: **औसत**, **अधिकतम**, **न्यूनतम**, **योग** या **गणना**। मेट्रिक के सामान्य एकत्रीकरण से शुरू होता है। |
| **समय सीमा** | सभी | क्वेरी जो रोलिंग विंडो पढ़ती है, **Past 1 Minute** से **Past 365 Days** तक। नया मॉनिटर **पिछले 5 मिनट** से शुरू होता है; किसी फ़ाइल सिस्टम या बकेट का कस्टम मेट्रिक **पिछले 15 मिनट** से; टेम्पलेट अपना मान सेट करते हैं। |
| **मेट्रिक्स चुनें** | उन्नत | क्वेरी बिल्डर: **मेट्रिक**, **इसके अनुसार एकत्र करें**, **एट्रिब्यूट से फ़िल्टर करें**, **इसके अनुसार समूहित करें**, साथ ही क्वेरी मिलाने के लिए **मेट्रिक जोड़ें** और **सूत्र जोड़ें**। |

एजेंट ऐरे एंडपॉइंट को हर 60 सेकंड में, और वॉल्यूम, होस्ट और पॉड को हर 2 मिनट में पढ़ता है, इसलिए 5 मिनट की विंडो में हमेशा एक सैंपल होता है। FlashBlade के फ़ाइल सिस्टम और बकेट वह हर 5 मिनट में पढ़ता है, इसलिए 15, और FlashArray डायरेक्टरी हर 30 मिनट में: डायरेक्टरी मॉनिटर को 60 मिनट की विंडो दें। ONTAP पर Harvest क्लस्टर का प्रदर्शन हर मिनट और उसका कॉन्फ़िगरेशन, स्थिति और EMS इवेंट हर 3 मिनट में पढ़ता है, इसलिए 5 मिनट की विंडो में हमेशा एक सैंपल होता है। PowerScale क्लस्टर और उसके हर नोड को वह हर 60 सेकंड में और उसके कोटा को हर 5 मिनट में पोल करता है: कोटा मॉनिटर को 15 मिनट की विंडो दें।

यह PowerStore को हर 5 मिनट और उसके क्लस्टर की स्थिति को हर 60 सेकंड पढ़ता है: PowerStore मॉनिटर को 15 मिनट की विंडो दें।

## Pure की सीरीज़ का ढाँचा

Pure **एक** मेट्रिक नाम पर कई आँकड़े रखता है और उन्हें एक लेबल से अलग करता है:

- **`dimension`** प्रदर्शन सीरीज़ पर। `purefa_array_performance_latency_usec` रीड लेटेंसी (`usec_per_read_op`), राइट लेटेंसी (`usec_per_write_op`), मिरर्ड राइट लेटेंसी, और हर एक का SAN, क्यू, QoS और सर्विस समय रखता है। हमेशा एक `dimension` पर फ़िल्टर करें: उनके पार औसत 200 µs की रीड लेटेंसी को क्यू के आँकड़े के साथ मिला देता है।
- **`space`** क्षमता सीरीज़ पर: `capacity`, `empty`, `snapshots`, `total_provisioned`, `total_physical`, `available_ratio` और अन्य।

कई सीरीज़ अपनी स्थिति एक **लेबल** में रखती हैं, ऐसे मान के साथ जो हमेशा 1 होता है:

| सीरीज़ | स्थिति लेबल | हर एक के लिए एक सीरीज़ |
| --- | --- | --- |
| `purefa_alerts_open` | `severity`, `summary`, `code` और `component_type` के साथ | खुला अलर्ट |
| `purefa_hw_component_status` | `component_status` | हार्डवेयर कंपोनेंट |
| `purefa_host_connectivity_info` | `status`, `details` के साथ | होस्ट |
| `purefa_drive_capacity_bytes` | `component_status` (मान ड्राइव की क्षमता है) | ड्राइव |

किसी खराब स्थिति पर फ़िल्टर की गई सीरीज़ तभी तक मौजूद रहती है जब तक कुछ उस स्थिति में है, इसलिए कोई सीरीज़ न होने का मतलब स्वस्थ है। इसीलिए **0 से ऊपर Max पर ट्रिगर और 0 पर रिकवर** उनके लिए सही रूप है, और टेम्पलेट इसी तरह बने हैं: उनके रिकवर मानदंड गायब सीरीज़ को शून्य मानते हैं। जब कोई भी सीरीज़ नहीं बचती, तो ऐसा टेम्पलेट तभी रिकवर होता है जब उसी विंडो में `purefa_info`, `purefb_info` या `powermax_array_info` आया हो, इसलिए रिपोर्ट करना बंद कर चुका ऐरे कुछ भी बंद नहीं करता।

PowerMax की हर सीरीज़ में एक ही आँकड़ा होता है, और उसका नाम उसी पर रखा गया है: `powermax_array_response_time_usec` रीड और राइट को `operation` से अलग करता है। उसकी स्थिति वाली सीरीज़ भी इसी तरह तभी तक मौजूद रहती हैं जब तक कुछ गड़बड़ है: `powermax_alert_open` तब तक जब तक Unisphere में कोई अलर्ट खुला है, `powermax_director_offline` तब तक जब तक कोई डायरेक्टर ऑनलाइन नहीं है, `powermax_port_offline` तब तक जब तक कोई ऐसा पोर्ट डाउन है जिस पर कोई निर्भर है, और `powermax_srdf_group_not_healthy` तब तक जब तक कोई SRDF समूह सस्पेंड या ऑफ़लाइन है।

मॉनिटर फ़िल्टर और ग्रुप-बाय कुंजियों में, एजेंट के एट्रिब्यूट `resource.` से शुरू होते हैं (`resource.storage.array.name`, `resource.storage.system`), जबकि Pure के अपने लेबल नहीं (`name`, `host`, `component_name`, `dimension`, `space`, `severity`), और न ही PowerMax के (`storage_group`, `volume`, `director`, `port_id`, `srdf_group`) या PowerScale के (`node`, `quota`, `drive`, `protocol`)।

## PowerStore की सीरीज़ कैसी बनी हैं

Dell का एक्सपोर्टर हर मेट्रिक नाम के लिए एक मान लिखता है, इसलिए PowerStore सीरीज़ को किसी लेबल फ़िल्टर की ज़रूरत नहीं होती। उसके लेबल ऑब्जेक्ट का नाम बताते हैं: `appliance_id` एक अप्लायंस, `name` एक हिस्सा, वॉल्यूम या फ़ाइल सिस्टम, और `volume_id`, `fc_port_id`, `eth_port_id`, `nas_id` या `volume_group_id` किसी प्रदर्शन सीरीज़ का ऑब्जेक्ट। उसकी स्थिति सीरीज़ स्वस्थ रहने तक 1 और वरना 0 होती हैं, इसलिए टेम्पलेट 1 से नीचे ट्रिगर होते हैं। उसके अपने अलर्ट syslog से आते हैं, और उनके टेम्पलेट, लॉग मॉनिटर, नीचे उसकी तालिका के बाद दिए गए हैं।

## ONTAP की सीरीज़ का ढाँचा

NetApp Harvest हर सीरीज़ को `netapp_<object>_<counter>` नाम देता है और ऑब्जेक्ट को उसके लेबल से पहचानता है: वॉल्यूम को `volume` से (अपने `svm` के भीतर), एग्रीगेट को `aggr` से, LUN को `lun` से (अपने `volume` और `svm` के भीतर), नोड को `node` से, डिस्क को `disk` से, शेल्फ़ को `shelf` से, SnapMirror संबंध को `destination_location` से। लेटेंसी प्रति ऑपरेशन माइक्रोसेकंड में होती है, `_ops` प्रति सेकंड ऑपरेशन और `_data` प्रति सेकंड बाइट।

ONTAP की स्थितियाँ तीन तरह से आती हैं:

| सीरीज़ | स्थिति | हर एक के लिए एक सीरीज़ |
| --- | --- | --- |
| `netapp_*_new_status` | 1 स्वस्थ, ऑनलाइन, चालू या चल रहा, 0 नहीं | ऑब्जेक्ट, हर पोल पर |
| `netapp_health_*_alerts` | मान 1, लेबल में `severity` (`error` या `warning`) और कारण के साथ | खुली समस्या: ख़राब डिस्क, शेल्फ़ की ख़राबी, अपने पार्टनर का काम न संभाल सकने वाला नोड, बंद पोर्ट, सिस्टम स्वास्थ्य अलर्ट |
| `netapp_ems_events` | मान 1, `message`, `severity` और इवेंट के पैरामीटर के साथ | EMS इवेंट, सिर्फ़ उस एक पोल के लिए जिसने उसे इकट्ठा किया; जोड़ी वाले इवेंट के क्लियर होने पर उसे एक बार फिर 0 के रूप में एक्सपोर्ट किया जाता है |

संख्या के रूप में स्थिति तब ट्रिगर होती है जब विंडो की हर रीडिंग 1 से कम हो, और कोई रीडिंग फिर से 1 होते ही रिकवर होती है। खुली समस्या तब तक ट्रिगर रहती है जब तक उसकी सीरीज़ मौजूद है, और उसके गायब होते ही रिकवर होती है, बशर्ते `netapp_cluster_new_status` अब भी आ रहा हो, इसलिए रुका हुआ एजेंट कुछ भी बंद नहीं करता। EMS इवेंट अपनी एक रीडिंग पर ट्रिगर होता है और जब तक वह टेम्पलेट के घंटे के भीतर है, खुला रहता है; बिना किसी और इवेंट के एक घंटा बीतने पर वह रिकवर होता है।

## पहले से बने अलर्ट टेम्पलेट

OneUptime 122 टेम्पलेट देता है — 12 FlashArray के लिए, 8 FlashBlade के लिए, 16 PowerStore के लिए, 31 ONTAP के लिए, 13 PowerMax के लिए, 13 PowerScale के लिए, 15 3PAR / Primera / Alletra के लिए और 14 Alletra 6000 / Nimble के लिए — और **किस पर अलर्ट करना है** सेक्शन ऐरे के प्लेटफ़ॉर्म वाले टेम्पलेट देता है। हर एक पूरा मॉनिटर बनाता है: मेट्रिक क्वेरी, उसके लेबल फ़िल्टर, ऑब्जेक्ट के अपने लेबल पर ग्रुप-बाय, एक मानदंड जो ट्रिगर करता है और एक जो रिकवर करता है। थ्रेशोल्ड शुरुआती बिंदु हैं जिन्हें आप संपादित कर सकते हैं।

मानदंड तभी ट्रिगर होता है जब शर्त विंडो के **हर** मान के लिए सही हो, सिवाय ONTAP के EMS टेम्पलेट के: Harvest किसी इवेंट को एक ही पोल के लिए एक्सपोर्ट करता है, इसलिए एक रीडिंग काफ़ी है। जो मॉनिटर क्षमता, लेटेंसी, लैग या अनुपात के थ्रेशोल्ड पर ट्रिगर हुआ, वह उससे 10% आगे जाने पर ही रिकवर होता है, इसलिए थ्रेशोल्ड के आसपास मँडराता मान बार-बार बदलाव नहीं करता। अलर्ट, हार्डवेयर और कनेक्टिविटी टेम्पलेट तब ट्रिगर होते हैं जब कोई स्थिति उनकी पूरी 5 मिनट की विंडो में दिखी हो, और उसके हटने के लगभग 5 मिनट बाद रिकवर होते हैं।

### FlashArray

| टेम्पलेट | श्रेणी | गंभीरता | किस पर नज़र | कब ट्रिगर होता है |
| --- | --- | --- | --- | --- |
| Array Stopped Reporting | उपलब्धता | गंभीर | `purefa_info`, Count, पिछले 10 मिनट | पूरी विंडो में कोई डेटा नहीं — Storage Array Agent रुक गया, उसने OneUptime तक का अपना रास्ता खो दिया या उसका टोकन रद्द कर दिया गया, या ऐरे ने उसे जवाब देना बंद कर दिया; डेटा फिर से आने पर रिकवर |
| Critical Array Alert | ऐरे स्वास्थ्य | गंभीर | `purefa_alerts_open` को `severity=critical` पर फ़िल्टर, `summary` के अनुसार Max, पिछले 5 मिनट | > 0 — ऐरे पर एक खुला गंभीर अलर्ट है (विफल कंपोनेंट, क्षमता आपात स्थिति, रेप्लिकेशन विफलता)। हर अलर्ट के लिए एक घटना; अलर्ट बंद होने पर रिकवर |
| Warning Array Alert | ऐरे स्वास्थ्य | चेतावनी | `purefa_alerts_open` को `severity=warning` पर फ़िल्टर, `summary` के अनुसार Max, पिछले 5 मिनट | > 0 — ऐरे पर एक खुला चेतावनी अलर्ट है। हर अलर्ट के लिए एक घटना; अलर्ट बंद होने पर रिकवर |
| Capacity Above 80% | क्षमता | चेतावनी | `purefa_array_space_utilization`, Max, पिछले 15 मिनट | > 80 — Pure का अपना पहला क्षमता थ्रेशोल्ड; ≤ 72 पर रिकवर |
| Capacity Above 90% | क्षमता | गंभीर | `purefa_array_space_utilization`, Max, पिछले 5 मिनट | > 90 — ऐरे राइट अस्वीकार करने के करीब है; ≤ 81 पर रिकवर |
| High Read Latency | प्रदर्शन | चेतावनी | `purefa_array_performance_latency_usec` को `dimension=usec_per_read_op` पर फ़िल्टर, Avg, पिछले 10 मिनट | > 5000 µs (5 ms) — FlashArray रीड सामान्यतः 1 ms से काफ़ी कम में पूरी होती है; ≤ 4500 पर रिकवर |
| High Write Latency | प्रदर्शन | चेतावनी | `purefa_array_performance_latency_usec` को `dimension=usec_per_write_op` पर फ़िल्टर, Avg, पिछले 10 मिनट | > 5000 µs (5 ms); ≤ 4500 पर रिकवर |
| Hardware Component Failed | हार्डवेयर | गंभीर | `purefa_hw_component_status` को `component_status=critical` पर फ़िल्टर, `component_name` के अनुसार Max, पिछले 5 मिनट | > 0 — कोई कंट्रोलर, पावर सप्लाई, पंखा, बे या पोर्ट गंभीर स्थिति में है और रिडंडेंसी खत्म हो गई है। हर कंपोनेंट के लिए एक घटना; ok रिपोर्ट करने पर रिकवर |
| Hardware Component Degraded | हार्डवेयर | चेतावनी | `purefa_hw_component_status` को `component_status=degraded` पर फ़िल्टर, `component_name` के अनुसार Max, पिछले 5 मिनट | > 0 — कोई कंपोनेंट डिग्रेड हो गया है। हर कंपोनेंट के लिए एक घटना; ok रिपोर्ट करने पर रिकवर |
| Drive Failed | हार्डवेयर | गंभीर | `purefa_drive_capacity_bytes` को `component_status=failed` पर फ़िल्टर, `component_name` के अनुसार Max, पिछले 5 मिनट | > 0 — कोई DirectFlash मॉड्यूल या SSD विफल हुआ और ऐरे बाकी पर फिर से बना रहा है। हर ड्राइव के लिए एक घटना; बदले जाने पर रिकवर |
| Host Lost Redundant Paths | होस्ट | चेतावनी | `purefa_host_connectivity_info` को `status=critical` पर फ़िल्टर, `host` के अनुसार Max, पिछले 5 मिनट | > 0 — होस्ट ऐरे तक एक कंट्रोलर से पहुँचता है या किसी से नहीं; कंट्रोलर फ़ेलओवर उसके स्टोरेज को ऑफ़लाइन कर देगा। हर होस्ट के लिए एक घटना; उसके पाथ लौटने पर रिकवर |
| Replication Lag Above 1 Minute | रेप्लिकेशन | चेतावनी | `purefa_pod_replica_links_lag_max_msec`, `local_pod` के अनुसार Max, पिछले 10 मिनट | > 60000 ms (60 s) — अभी फ़ेलओवर योजना से ज़्यादा हाल की राइट खो देगा। हर पॉड के लिए एक घटना; ≤ 54000 पर रिकवर |

### FlashBlade

| टेम्पलेट | श्रेणी | गंभीरता | किस पर नज़र | कब ट्रिगर होता है |
| --- | --- | --- | --- | --- |
| Array Stopped Reporting | उपलब्धता | गंभीर | `purefb_info`, Count, पिछले 10 मिनट | पूरी विंडो में कोई डेटा नहीं — एजेंट, उसके एक्सपोर्टर या FlashBlade ने जवाब देना बंद कर दिया; डेटा फिर से आने पर रिकवर |
| Critical Array Alert | ऐरे स्वास्थ्य | गंभीर | `purefb_alerts_open` को `severity=critical` पर फ़िल्टर, `summary` के अनुसार Max, पिछले 5 मिनट | > 0 — FlashBlade पर एक खुला गंभीर अलर्ट है। हर अलर्ट के लिए एक घटना; अलर्ट बंद होने पर रिकवर |
| Warning Array Alert | ऐरे स्वास्थ्य | चेतावनी | `purefb_alerts_open` को `severity=warning` पर फ़िल्टर, `summary` के अनुसार Max, पिछले 5 मिनट | > 0 — FlashBlade पर एक खुला चेतावनी अलर्ट है। हर अलर्ट के लिए एक घटना; अलर्ट बंद होने पर रिकवर |
| Capacity Above 80% | क्षमता | चेतावनी | `purefb_array_space_utilization` को `type=array` पर फ़िल्टर, Max, पिछले 15 मिनट | > 80; ≤ 72 पर रिकवर |
| Capacity Above 90% | क्षमता | गंभीर | `purefb_array_space_utilization` को `type=array` पर फ़िल्टर, Max, पिछले 5 मिनट | > 90 — भरने पर हर क्लाइंट के लिए राइट विफल होती हैं; ≤ 81 पर रिकवर |
| Hardware Component Unhealthy | हार्डवेयर | गंभीर | `purefb_hardware_health`, `name` के अनुसार Min, पिछले 5 मिनट | < 1 — कोई ब्लेड, फ़ैब्रिक मॉड्यूल, पावर सप्लाई या पंखा स्वस्थ नहीं है (अप्रयुक्त स्लॉट 2 रिपोर्ट करता है)। हर कंपोनेंट के लिए एक घटना; ≥ 1 पर रिकवर |
| High Read Latency | प्रदर्शन | चेतावनी | `purefb_array_performance_latency_usec` को `dimension=usec_per_read_op` और `protocol=all` पर फ़िल्टर, Avg, पिछले 10 मिनट | > 10000 µs (10 ms) सभी प्रोटोकॉल में; ≤ 9000 पर रिकवर |
| File System Near Full | फ़ाइल सिस्टम | चेतावनी | `purefb_file_systems_space_bytes` को `space=available_ratio` पर फ़िल्टर, `name` के अनुसार Min, पिछले 15 मिनट | < 0.1 — फ़ाइल सिस्टम के प्रोविज़न किए गए आकार का 10% से कम बचा है। हर फ़ाइल सिस्टम के लिए एक घटना; ≥ 0.11 पर रिकवर |

### PowerStore

| टेम्पलेट | श्रेणी | गंभीरता | किस पर नज़र | कब ट्रिगर होता है |
| --- | --- | --- | --- | --- |
| Array Stopped Reporting | उपलब्धता | गंभीर | `powerstore_cluster`, Count, पिछले 10 मिनट | पूरी विंडो में कोई डेटा नहीं — एजेंट, Dell के एक्सपोर्टर या क्लस्टर ने जवाब देना बंद कर दिया; डेटा फिर से आने पर रिकवर |
| Capacity Above 80% | क्षमता | चेतावनी | `powerstore_cap_physical_used_percent`, `appliance_id` के अनुसार Max, पिछले 15 मिनट | > 80 — किसी अप्लायंस की क्षमता भर रही है; ≤ 72 पर रिकवर |
| Capacity Above 90% | क्षमता | गंभीर | `powerstore_cap_physical_used_percent`, `appliance_id` के अनुसार Max, पिछले 15 मिनट | > 90 — कोई अप्लायंस राइट ठुकराने के करीब है; ≤ 81 पर रिकवर |
| High Read Latency | प्रदर्शन | चेतावनी | `powerstore_perf_avg_read_latency`, `appliance_id` के अनुसार Avg, पिछले 15 मिनट | > 5000 µs (5 ms); ≤ 4500 पर रिकवर |
| High Write Latency | प्रदर्शन | चेतावनी | `powerstore_perf_avg_write_latency`, `appliance_id` के अनुसार Avg, पिछले 15 मिनट | > 5000 µs (5 ms); ≤ 4500 पर रिकवर |
| Drive Failed | हार्डवेयर | गंभीर | `powerstore_hardware_drive_state`, `name` के अनुसार Min, पिछले 10 मिनट | < 1 — कोई ड्राइव खराब हो गई या निकाल दी गई; ≥ 1 पर रिकवर |
| Node Unhealthy | हार्डवेयर | गंभीर | `powerstore_hardware_node_state`, `name` के अनुसार Min, पिछले 10 मिनट | < 1 — कोई नोड Healthy नहीं है; ≥ 1 पर रिकवर |
| Power Supply Unhealthy | हार्डवेयर | चेतावनी | `powerstore_hardware_power_supply_state`, `name` के अनुसार Min, पिछले 10 मिनट | < 1 — कोई पावर सप्लाई खराब हो गई या उसकी पावर चली गई; ≥ 1 पर रिकवर |
| Fan Unhealthy | हार्डवेयर | चेतावनी | `powerstore_hardware_fan_state`, `name` के अनुसार Min, पिछले 10 मिनट | < 1 — कोई फ़ैन खराब हो गया; ≥ 1 पर रिकवर |
| Battery Unhealthy | हार्डवेयर | चेतावनी | `powerstore_hardware_battery_state`, `name` के अनुसार Min, पिछले 10 मिनट | < 1 — किसी बैटरी बैकअप मॉड्यूल में खराबी आ गई; ≥ 1 पर रिकवर |
| Drive Wearing Out | हार्डवेयर | चेतावनी | `powerstore_wear_metrics_by_drive`, `name` के अनुसार Min, पिछले 15 मिनट | < 10 — किसी ड्राइव का 10% से कम एंड्योरेंस बचा है; ≥ 11 पर रिकवर |
| NAS Server Not Started | फ़ाइल सिस्टम | चेतावनी | `powerstore_nas_server_operational_status`, `name` के अनुसार Max, पिछले 10 मिनट | < 1 — कोई NAS सर्वर रुका हुआ है या डिग्रेड है; ≥ 1 पर रिकवर |
| Volume Not Ready | ऐरे स्वास्थ्य | चेतावनी | `powerstore_volume_state`, `name` के अनुसार Max, पिछले 15 मिनट | < 1 — कोई वॉल्यूम ऑफ़लाइन है; ≥ 1 पर रिकवर |
| File System Near Full | फ़ाइल सिस्टम | चेतावनी | `powerstore_filesystem_logical_used_percent`, `name` के अनुसार Max, पिछले 15 मिनट | > 90 — कोई फ़ाइल सिस्टम लगभग भर गया है; ≤ 81 पर रिकवर |
| Cluster Not Configured | ऐरे स्वास्थ्य | चेतावनी | `powerstore_cluster`, Max, पिछले 10 मिनट | < 1 — क्लस्टर Configured नहीं है; ≥ 1 पर रिकवर |
| Metro Witness Not Connected | रेप्लिकेशन | चेतावनी | `powerstore_metro_witness_status`, `name` के अनुसार Min, पिछले 10 मिनट | > 0 — कोई Metro Witness कनेक्टेड नहीं है; फिर से OK होने पर रिकवर |

### syslog से PowerStore अलर्ट

PowerStore के अपने अलर्ट लॉग के रूप में आते हैं, इसलिए उनके टेम्पलेट **लॉग** मॉनिटर हैं, जो ऐरे के **सुझाव** पेज पर **ऐरे अलर्ट** के अंतर्गत दिए जाते हैं। हर एक PowerStore अलर्ट के लिए एक अलर्ट खोलता है, `powerstore.resource.name` और `powerstore.alert.id` के अनुसार समूहित, और PowerStore के उस अलर्ट को हटाने पर उसे हल करता है:

| टेम्पलेट | गंभीरता | इस वाली लाइन पर खुलता है | इस पर हल होता है |
| --- | --- | --- | --- |
| Critical Array Alert | गंभीर | `powerstore.alert.severity=Critical` | `powerstore.alert.state=Cleared` |
| Major Array Alert | चेतावनी | `powerstore.alert.severity=Major` | `powerstore.alert.state=Cleared` |
| Port Link Down | चेतावनी | `powerstore.event.code=0x00307404` | `powerstore.alert.state=Cleared` |

### ONTAP

| टेम्पलेट | श्रेणी | गंभीरता | किस पर नज़र | कब ट्रिगर होता है |
| --- | --- | --- | --- | --- |
| Array Stopped Reporting | उपलब्धता | गंभीर | `netapp_cluster_new_status`, Count, पिछले 10 मिनट | पूरी विंडो में कोई डेटा नहीं — एजेंट या Harvest रुक गया, या क्लस्टर ने Harvest को जवाब देना बंद कर दिया; डेटा फिर से आने पर रिकवर |
| Cluster Not Healthy | ऐरे स्वास्थ्य | चेतावनी | `netapp_cluster_new_status`, Min, पिछले 10 मिनट | < 1 — ONTAP क्लस्टर को स्वस्थ नहीं बताता; ≥ 1 पर रिकवर |
| System Health Alert | ऐरे स्वास्थ्य | चेतावनी | `netapp_health_support_alerts`, `name` के अनुसार Max, पिछले 5 मिनट | > 0 — ONTAP के सिस्टम स्वास्थ्य मॉनिटर ने एक अलर्ट उठाया (किसी शेल्फ़ तक का गायब पाथ, नोड की कनेक्टिविटी समस्या)। हर अलर्ट के लिए एक घटना; ONTAP के उसे क्लियर करने पर रिकवर |
| Emergency EMS Event | ऐरे स्वास्थ्य | गंभीर | `netapp_ems_events` को `severity=emergency` पर फ़िल्टर, `message` के अनुसार Max, पिछले 1 घंटे, कोई भी रीडिंग | > 0 — ONTAP ने emergency स्तर का इवेंट लॉग किया। हर इवेंट के लिए एक घटना; बिना किसी और इवेंट के एक घंटा बीतने पर रिकवर |
| Alert EMS Event | ऐरे स्वास्थ्य | गंभीर | `netapp_ems_events` को `severity=alert` पर फ़िल्टर, `message` के अनुसार Max, पिछले 1 घंटे, कोई भी रीडिंग | > 0 — ONTAP ने alert स्तर का इवेंट लॉग किया (कोई पंखा ख़राब हुआ); बिना किसी और इवेंट के एक घंटा बीतने पर रिकवर |
| Disk Out of Service | हार्डवेयर | चेतावनी | `netapp_ems_events` को `message=disk.outOfService` पर फ़िल्टर, `disk` के अनुसार Max, पिछले 1 घंटे, कोई भी रीडिंग | > 0 — ONTAP ने एक डिस्क को सेवा से बाहर किया; बिना किसी और इवेंट के एक घंटा बीतने पर रिकवर |
| Node Panic | हार्डवेयर | गंभीर | `netapp_ems_events` को `message=sk.panic` पर फ़िल्टर, `node` के अनुसार Max, पिछले 1 घंटे, कोई भी रीडिंग | > 0 — एक नोड पैनिक होकर रीबूट हुआ, और उसके पार्टनर ने उसका स्टोरेज संभाल लिया; बिना किसी और इवेंट के एक घंटा बीतने पर रिकवर |
| Aggregate Above 80% | क्षमता | चेतावनी | `netapp_aggr_space_used_percent`, `aggr` के अनुसार Max, पिछले 15 मिनट | > 80; ≤ 72 पर रिकवर |
| Aggregate Above 90% | क्षमता | गंभीर | `netapp_aggr_space_used_percent`, `aggr` के अनुसार Max, पिछले 5 मिनट | > 90 — उस पर के वॉल्यूम अब बढ़ नहीं सकते; ≤ 81 पर रिकवर |
| Volume Above 90% | क्षमता | चेतावनी | `netapp_volume_size_used_percent`, `volume` और `svm` के अनुसार Max, पिछले 15 मिनट | > 90; ≤ 81 पर रिकवर |
| Volume Above 98% | क्षमता | गंभीर | `netapp_volume_size_used_percent`, `volume` और `svm` के अनुसार Max, पिछले 5 मिनट | > 98 — क्लाइंट को जगह खत्म होने की त्रुटियाँ मिलती हैं, और उसमें रखा LUN ऑफ़लाइन हो सकता है; ≤ 88.2 पर रिकवर |
| High Read Latency | प्रदर्शन | चेतावनी | `netapp_cluster_read_latency`, Avg, पिछले 15 मिनट | > 10000 µs (10 ms); ≤ 9000 पर रिकवर |
| High Write Latency | प्रदर्शन | चेतावनी | `netapp_cluster_write_latency`, Avg, पिछले 15 मिनट | > 10000 µs (10 ms); ≤ 9000 पर रिकवर |
| Volume Latency Above 20 ms | प्रदर्शन | चेतावनी | `netapp_volume_read_latency`, `volume` और `svm` के अनुसार Avg, पिछले 15 मिनट | > 20000 µs; ≤ 18000 पर रिकवर |
| Node Not Healthy | हार्डवेयर | गंभीर | `netapp_node_new_status`, `node` के अनुसार Min, पिछले 10 मिनट | < 1 — ONTAP नोड को स्वस्थ नहीं बताता; ≥ 1 पर रिकवर |
| Takeover Not Possible | हार्डवेयर | गंभीर | `netapp_health_ha_alerts`, `node` के अनुसार Max, पिछले 5 मिनट | > 0 — एक नोड अपने HA पार्टनर का काम नहीं संभाल सकता, इसलिए किसी विफलता से उस पार्टनर का स्टोरेज ऑफ़लाइन हो जाएगा; फिर से संभाल सकने पर रिकवर |
| Disk Failed | हार्डवेयर | गंभीर | `netapp_health_disk_alerts` को `container_type=broken` पर फ़िल्टर, `disk` के अनुसार Max, पिछले 5 मिनट | > 0 — एक डिस्क ख़राब है; बदले जाने पर रिकवर |
| Shelf Fault | हार्डवेयर | गंभीर | `netapp_health_shelf_alerts` को `severity=error` पर फ़िल्टर, `shelf` के अनुसार Max, पिछले 5 मिनट | > 0 — ONTAP किसी डिस्क शेल्फ़ पर त्रुटि बताता है (पावर सप्लाई, मॉड्यूल, पाथ); ONTAP के उसे क्लियर करने पर रिकवर |
| Node Fan Failed | हार्डवेयर | चेतावनी | `netapp_node_failed_fan`, `node` के अनुसार Max, पिछले 10 मिनट | > 0 ख़राब पंखे; ≤ 0 पर रिकवर |
| Node Power Supply Failed | हार्डवेयर | गंभीर | `netapp_node_failed_power`, `node` के अनुसार Max, पिछले 10 मिनट | > 0 ख़राब पावर सप्लाई; ≤ 0 पर रिकवर |
| Shelf Power Supply Failed | हार्डवेयर | गंभीर | `netapp_shelf_psu_status`, `shelf` के अनुसार Min, पिछले 10 मिनट | < 1 — किसी शेल्फ़ की पावर सप्लाई सामान्य नहीं है; ≥ 1 पर रिकवर |
| Shelf Fan Failed | हार्डवेयर | चेतावनी | `netapp_shelf_fan_status`, `shelf` के अनुसार Min, पिछले 10 मिनट | < 1 — किसी शेल्फ़ का पंखा सामान्य नहीं है; ≥ 1 पर रिकवर |
| Ethernet Port Down | हार्डवेयर | चेतावनी | `netapp_health_network_ethernet_port_alerts`, `port` और `node` के अनुसार Max, पिछले 5 मिनट | > 0 — एक सक्षम Ethernet पोर्ट बंद है; उसका लिंक फिर से चालू होने पर रिकवर |
| FC Port Link Failures | हार्डवेयर | चेतावनी | `netapp_fcp_link_failure`, `port` और `node` के अनुसार Max, पिछले 15 मिनट | > 0 — विंडो के दौरान किसी Fibre Channel पोर्ट का लिंक विफल हुआ; ≤ 0 पर रिकवर |
| SnapMirror Behind Schedule | रेप्लिकेशन | चेतावनी | `netapp_snapmirror_lag_time` को `netapp_snapmirror_schedule_seconds` से भाग देकर, `destination_location` के अनुसार Max, पिछले 15 मिनट | > 1.5 — कोई संबंध अपने शेड्यूल के डेढ़ अंतराल से ज़्यादा पीछे है (घंटे भर वाले शेड्यूल पर 90 मिनट); ≤ 1.35 पर रिकवर |
| SnapMirror Relationship Unhealthy | रेप्लिकेशन | गंभीर | `netapp_snapmirror_labels` को `healthy=false` पर फ़िल्टर, `destination_location` के अनुसार Max, पिछले 5 मिनट | > 0 — ONTAP संबंध को अस्वस्थ बताता है, कारण उसके `unhealthy_reason` लेबल में; ONTAP के उसे स्वस्थ बताने पर रिकवर |
| SnapMirror Lag Above 1 Day | रेप्लिकेशन | चेतावनी | `netapp_snapmirror_lag_time`, `destination_location` के अनुसार Max, पिछले 15 मिनट | > 86400 s, उसका शेड्यूल जो भी हो; ≤ 77760 पर रिकवर |
| Aggregate Offline | उपलब्धता | गंभीर | `netapp_aggr_new_status`, `aggr` के अनुसार Min, पिछले 10 मिनट | < 1 — कोई एग्रीगेट ऑनलाइन नहीं है, इसलिए उसके किसी भी वॉल्यूम तक नहीं पहुँचा जा सकता; ≥ 1 पर रिकवर |
| Volume Offline | उपलब्धता | चेतावनी | `netapp_volume_new_status`, `volume` और `svm` के अनुसार Min, पिछले 10 मिनट | < 1 — कोई वॉल्यूम ऑनलाइन नहीं है; ≥ 1 पर रिकवर |
| LUN Offline | उपलब्धता | गंभीर | `netapp_lun_new_status`, `lun`, `volume` और `svm` के अनुसार Min, पिछले 10 मिनट | < 1 — कोई LUN ऑनलाइन नहीं है, और उसके होस्ट वह डिस्क खो चुके हैं; ≥ 1 पर रिकवर |
| SVM Stopped | उपलब्धता | चेतावनी | `netapp_svm_labels` को `state=stopped` और `type=data` पर फ़िल्टर, `svm` के अनुसार Max, पिछले 10 मिनट | > 0 — कोई डेटा SVM रुका हुआ है; फिर से चलने पर रिकवर। ONTAP जिन SVM को अपने लिए रखता है, उन पर कभी नज़र नहीं रखी जाती |

### PowerMax

| टेम्पलेट | श्रेणी | गंभीरता | किस पर नज़र | कब ट्रिगर होता है |
| --- | --- | --- | --- | --- |
| Array Stopped Reporting | उपलब्धता | गंभीर | `powermax_array_info`, Count, पिछले 10 मिनट | पूरी विंडो में कोई डेटा नहीं — प्रोब ने ऐरे का संग्रह बंद कर दिया: उसका कनेक्शन विफल हो रहा है (**कनेक्शन** के अंतर्गत उसका पेज कारण बताता है), प्रोब डिस्कनेक्ट है, या Unisphere अब ऐरे को प्रबंधित नहीं करता; डेटा फिर से आने पर रिकवर |
| Critical Unisphere Alert | ऐरे स्वास्थ्य | गंभीर | `powermax_alert_open` को `severity=critical` पर फ़िल्टर, `description` के अनुसार Max, पिछले 10 मिनट | > 0 — Unisphere में ऐरे के लिए Critical या Fatal गंभीरता का एक खुला अलर्ट है। हर अलर्ट के लिए एक घटना; Unisphere में अलर्ट स्वीकार या क्लियर होने पर रिकवर |
| Warning Unisphere Alert | ऐरे स्वास्थ्य | चेतावनी | `powermax_alert_open` को `severity=warning` पर फ़िल्टर, `description` के अनुसार Max, पिछले 10 मिनट | > 0 — Unisphere में Warning या Minor गंभीरता का एक खुला अलर्ट है। हर अलर्ट के लिए एक घटना; अलर्ट स्वीकार या क्लियर होने पर रिकवर |
| Performance Collection Off | ऐरे स्वास्थ्य | चेतावनी | `powermax_array_performance_collection`, Min, पिछले 15 मिनट | < 1 — Unisphere ऐरे का 5-मिनट वाला परफ़ॉर्मेंस इकट्ठा नहीं करता, इसलिए किसी प्रतिक्रिया समय, IOPS या थ्रूपुट का न चार्ट बनता है, न उस पर अलर्ट होता है; ≥ 1 पर रिकवर |
| Storage Resource Pool Above 80% | क्षमता | चेतावनी | `powermax_srp_capacity_used_percent`, `srp` के अनुसार Max, पिछले 15 मिनट | > 80 — पूल भर जाने पर उसके स्टोरेज समूह नए राइट लेना बंद कर देते हैं। हर पूल के लिए एक घटना; ≤ 72 पर रिकवर |
| Storage Resource Pool Above 90% | क्षमता | गंभीर | `powermax_srp_capacity_used_percent`, `srp` के अनुसार Max, पिछले 15 मिनट | > 90 — भरते ही उसके स्टोरेज समूहों में राइट विफल हो जाते हैं। हर पूल के लिए एक घटना; ≤ 81 पर रिकवर |
| Storage Group Response Time Above 5 ms | प्रदर्शन | चेतावनी | `powermax_storage_group_response_time_usec`, `storage_group` के अनुसार Avg, पिछले 15 मिनट | > 5000 µs (5 ms) — PowerMax सामान्यतः एक मिलीसेकंड से काफ़ी कम में जवाब देता है। हर स्टोरेज समूह के लिए एक घटना; ≤ 4500 पर रिकवर |
| High Read Response Time | प्रदर्शन | चेतावनी | `powermax_array_response_time_usec` को `operation=read` पर फ़िल्टर, Avg, पिछले 15 मिनट | > 3000 µs (3 ms); ≤ 2700 पर रिकवर |
| High Write Response Time | प्रदर्शन | चेतावनी | `powermax_array_response_time_usec` को `operation=write` पर फ़िल्टर, Avg, पिछले 15 मिनट | > 3000 µs (3 ms) — सिंक्रोनस SRDF हर राइट में रिमोट ऐरे तक का राउंड ट्रिप जोड़ता है; ≤ 2700 पर रिकवर |
| Director Not Online | हार्डवेयर | गंभीर | `powermax_director_offline`, `component` के अनुसार Max, पिछले 10 मिनट | > 0 — कोई डायरेक्टर ऑनलाइन नहीं है, और ऐरे बाकी डायरेक्टर पर चलता है। हर डायरेक्टर के लिए एक घटना; फिर से ऑनलाइन होने पर रिकवर |
| Port Down | हार्डवेयर | चेतावनी | `powermax_port_offline`, `component` के अनुसार Max, पिछले 10 मिनट | > 0 — किसी port group, masking view या SRDF समूह का कोई पोर्ट चालू नहीं है। हर पोर्ट के लिए एक घटना; फिर से चालू होने पर रिकवर |
| SRDF Group Suspended or Offline | रेप्लिकेशन | गंभीर | `powermax_srdf_group_not_healthy`, `srdf_group` के अनुसार Max, पिछले 10 मिनट | > 0 — समूह का लिंक ऑफ़लाइन है या उसके पेयर सस्पेंड, स्प्लिट या फ़ेलओवर हो चुके हैं, इसलिए रिमोट कॉपी अद्यतन नहीं रहती। हर समूह के लिए एक घटना; फिर से सिंक होने पर रिकवर |
| SRDF/A Lag Above 2 Minutes | रेप्लिकेशन | चेतावनी | `powermax_srdf_group_lag_seconds`, `srdf_group` के अनुसार Avg, पिछले 15 मिनट | > 120 (2 मिनट) — अभी फ़ेलओवर योजना से ज़्यादा हाल की राइट खो देगा। हर समूह के लिए एक घटना; ≤ 108 पर रिकवर |

### PowerScale

| टेम्पलेट | श्रेणी | गंभीरता | किस पर नज़र | कब ट्रिगर होता है |
| --- | --- | --- | --- | --- |
| Array Stopped Reporting | उपलब्धता | गंभीर | `powerscale_cluster_health`, Count, पिछले 10 मिनट | पूरी विंडो में कोई डेटा नहीं — Storage Array Agent रुक गया, उसने OneUptime तक का अपना रास्ता खो दिया या उसका टोकन रद्द कर दिया गया, या क्लस्टर ने उसके पोल का जवाब देना बंद कर दिया; डेटा फिर से आने पर रिकवर |
| Cluster Needs Attention | ऐरे स्वास्थ्य | चेतावनी | `powerscale_cluster_health`, Max, पिछले 5 मिनट | > 0 — OneFS बताता है कि क्लस्टर को ध्यान देने की ज़रूरत है, वह डाउन है या अमान्य है, और `isi event groups list` कारण बताता है; ≤ 0 पर रिकवर |
| Cluster Down | ऐरे स्वास्थ्य | गंभीर | `powerscale_cluster_health`, Max, पिछले 5 मिनट | ≥ 2 — OneFS क्लस्टर को डाउन या अमान्य बताता है; < 2 पर रिकवर |
| Node Offline | हार्डवेयर | गंभीर | `powerscale_cluster_offline_nodes`, Max, पिछले 5 मिनट | > 0 — क्लस्टर का कोई नोड ऑफ़लाइन है, और `offline_nodes` बताता है कि कौन-सा; ≤ 0 पर रिकवर |
| Node Needs Attention | हार्डवेयर | चेतावनी | `powerscale_node_health`, `node` के अनुसार Max, पिछले 5 मिनट | > 0 — कोई नोड बताता है कि उसे ध्यान देने की ज़रूरत है, वह डाउन है या अमान्य है। हर नोड के लिए एक घटना; ≤ 0 पर रिकवर |
| Node Read-Only | हार्डवेयर | चेतावनी | `powerscale_node_read_only`, `node` के अनुसार Max, पिछले 5 मिनट | > 0 — कोई नोड केवल-पढ़ने वाले मोड में है, और उससे जुड़े क्लाइंट लिख नहीं सकते। हर नोड के लिए एक घटना; ≤ 0 पर रिकवर |
| Drive Failed | हार्डवेयर | गंभीर | `powerscale_drive_size_bytes` को `status=DEAD` पर फ़िल्टर, `drive` के अनुसार Count, पिछले 5 मिनट | > 0 — कोई ड्राइव डेड है, और OneFS उसका डेटा बाकी ड्राइव पर फिर से सुरक्षित करता है। हर ड्राइव के लिए एक घटना; कोई दूसरी स्थिति रिपोर्ट करने पर रिकवर |
| Drive Smartfailed | हार्डवेयर | चेतावनी | `powerscale_drive_size_bytes` को `status=SMARTFAIL` पर फ़िल्टर, `drive` के अनुसार Count, पिछले 5 मिनट | > 0 — OneFS विफल होती ड्राइव का डेटा उसे बदले जाने से पहले उससे हटा रहा है। हर ड्राइव के लिए एक घटना; कोई दूसरी स्थिति रिपोर्ट करने पर रिकवर |
| Capacity Above 80% | क्षमता | चेतावनी | `powerscale_ifs_used_percent`, Max, पिछले 15 मिनट | > 80, वर्चुअल हॉट स्पेयर के लिए रखी गई जगह गिनकर; ≤ 72 पर रिकवर |
| Capacity Above 90% | क्षमता | गंभीर | `powerscale_ifs_used_percent`, Max, पिछले 5 मिनट | > 90 — क्लस्टर राइट अस्वीकार करने के करीब है; ≤ 81 पर रिकवर |
| Quota Near Its Limit | क्षमता | चेतावनी | `powerscale_quota_used_percent`, `quota` के अनुसार Max, पिछले 15 मिनट | उसकी हार्ड सीमा का > 90, या हार्ड सीमा न होने पर उसकी सॉफ़्ट सीमा का। हर कोटा के लिए एक घटना; ≤ 81 पर रिकवर |
| Quota Full | क्षमता | गंभीर | `powerscale_quota_used_percent`, `quota` के अनुसार Max, पिछले 15 मिनट | ≥ 100 — हार्ड सीमा पर कोटा के पाथ के नीचे राइट विफल होती हैं। हर कोटा के लिए एक घटना; < 90 पर रिकवर |
| High Protocol Latency | प्रदर्शन | चेतावनी | `powerscale_protocol_latency_microseconds`, `protocol` के अनुसार Max, पिछले 10 मिनट | सबसे धीमे नोड पर > 20000 µs (20 ms)। हर प्रोटोकॉल के लिए एक घटना; ≤ 18000 पर रिकवर |

### 3PAR / Primera / Alletra

| टेम्पलेट | श्रेणी | गंभीरता | किस पर नज़र | कब ट्रिगर होता है |
| --- | --- | --- | --- | --- |
| Array Stopped Reporting | उपलब्धता | गंभीर | `hpewsapi_array_info`, Count, पिछले 10 मिनट | पूरी विंडो में कोई डेटा नहीं — प्रोब ने ऐरे का संग्रह बंद कर दिया: उसका कनेक्शन विफल हो रहा है (**कनेक्शन** के अंतर्गत उसका पेज कारण बताता है), प्रोब डिस्कनेक्ट है, या WSAPI ने जवाब देना बंद कर दिया है; डेटा फिर से आने पर रिकवर |
| Critical HPE Array Alert | ऐरे स्वास्थ्य | गंभीर | `hpewsapi_alert_open` को `severity=critical` पर फ़िल्टर, `description` के अनुसार Max, पिछले 10 मिनट | > 0 — ऐरे में Fatal, Critical या Major गंभीरता का एक खुला अस्वीकृत अलर्ट है। हर अलर्ट के लिए एक घटना; अलर्ट ठीक या स्वीकार होने पर रिकवर |
| Warning HPE Array Alert | ऐरे स्वास्थ्य | चेतावनी | `hpewsapi_alert_open` को `severity=warning` पर फ़िल्टर, `description` के अनुसार Max, पिछले 10 मिनट | > 0 — ऐरे में Minor या Degraded गंभीरता का एक खुला अस्वीकृत अलर्ट है। हर अलर्ट के लिए एक घटना; अलर्ट ठीक या स्वीकार होने पर रिकवर |
| Controller Node Offline | हार्डवेयर | गंभीर | `hpewsapi_node_offline`, `component` के अनुसार Max, पिछले 10 मिनट | > 0 — कोई कंट्रोलर नोड ऑफ़लाइन, ख़राब या विफल है, जिससे उस नोड पर कैश रिडंडेंसी और होस्ट पाथ समाप्त हो जाते हैं। हर कंट्रोलर नोड के लिए एक घटना; नोड फिर से ऑनलाइन होने पर रिकवर |
| Physical Drive Failed or Degraded | हार्डवेयर | गंभीर | `hpewsapi_disk_unhealthy`, `component` के अनुसार Max, पिछले 10 मिनट | > 0 — कोई भौतिक ड्राइव ख़राब या विफल है। हर ड्राइव के लिए एक घटना; ड्राइव सामान्य स्थिति में लौटने पर रिकवर |
| Port Down | हार्डवेयर | चेतावनी | `hpewsapi_port_offline`, `component` के अनुसार Max, पिछले 10 मिनट | > 0 — कोई कॉन्फ़िगर किया गया होस्ट, डिस्क या Remote Copy पोर्ट तैयार नहीं है। खाली पोर्ट को अनदेखा किया जाता है। हर पोर्ट के लिए एक घटना; पोर्ट फिर से तैयार होने पर रिकवर |
| CPG Degraded or Failed | ऐरे स्वास्थ्य | गंभीर | `hpewsapi_cpg_not_normal`, `cpg` के अनुसार Max, पिछले 10 मिनट | > 0 — कोई Common Provisioning Group ख़राब या विफल है। हर CPG के लिए एक घटना; सामान्य स्थिति रिपोर्ट होने पर रिकवर |
| Array Capacity Above 80% | क्षमता | चेतावनी | `hpewsapi_array_capacity_used_percent`, Max, पिछले 15 मिनट | > 80 — ऐरे अपने सभी ड्राइव टियर में भर रहा है; ≤ 72 पर रिकवर |
| Array Capacity Above 90% | क्षमता | गंभीर | `hpewsapi_array_capacity_used_percent`, Max, पिछले 15 मिनट | > 90 — खाली चंकलेट समाप्त होने पर थिन वॉल्यूम राइट स्वीकार करना बंद कर देते हैं; ≤ 81 पर रिकवर |
| Failed Physical Capacity Detected | हार्डवेयर | गंभीर | `hpewsapi_array_capacity_failed_bytes`, Max, पिछले 10 मिनट | > 0 — ऐरे विफल ड्राइव या चंकलेट से अनुपलब्ध क्षमता रिपोर्ट करता है; ≤ 0 पर रिकवर |
| CPG Growth Limit Above 80% | क्षमता | चेतावनी | `hpewsapi_cpg_capacity_used_percent`, `cpg` के अनुसार Max, पिछले 15 मिनट | > 80 — किसी Common Provisioning Group ने अपनी वृद्धि सीमा का 80% से अधिक उपयोग कर लिया है। हर CPG के लिए एक घटना; ≤ 72 पर रिकवर |
| Remote Copy Group Not Replicating | रेप्लिकेशन | गंभीर | `hpewsapi_rcg_not_healthy`, `rcg` के अनुसार Max, पिछले 10 मिनट | > 0 — कोई Remote Copy समूह रुका हुआ, failsafe, लॉगिंग, असिंक या पुराना है। हर समूह के लिए एक घटना; रेप्लिकेशन स्वस्थ होने पर रिकवर |
| High Read Latency | प्रदर्शन | चेतावनी | `hpewsapi_array_latency_usec` को `operation=read` पर फ़िल्टर, Avg, पिछले 15 मिनट | > 5000 µs (5 ms) — पूरे ऐरे में होस्ट रीड का औसत 5 ms से अधिक है; ≤ 4500 पर रिकवर |
| High Write Latency | प्रदर्शन | चेतावनी | `hpewsapi_array_latency_usec` को `operation=write` पर फ़िल्टर, Avg, पिछले 15 मिनट | > 5000 µs (5 ms) — पूरे ऐरे में होस्ट राइट का औसत 5 ms से अधिक है; ≤ 4500 पर रिकवर |
| High Controller CPU Utilization | प्रदर्शन | चेतावनी | `hpewsapi_array_cpu_busy_percent`, Avg, पिछले 15 मिनट | > 85 — कंट्रोलर नोड का अधिकतम CPU उपयोग 85% व्यस्त से ऊपर बना हुआ है; ≤ 76.5 पर रिकवर |

### Alletra 6000 / Nimble

| टेम्पलेट | श्रेणी | गंभीरता | किस पर नज़र | कब ट्रिगर होता है |
| --- | --- | --- | --- | --- |
| Array Stopped Reporting | उपलब्धता | गंभीर | `hpenimble_array_info`, Count, पिछले 10 मिनट | पूरी विंडो में कोई डेटा नहीं — प्रोब ने ऐरे समूह का संग्रह बंद कर दिया: उसका कनेक्शन विफल हो रहा है (**कनेक्शन** के अंतर्गत उसका पेज कारण बताता है), प्रोब डिस्कनेक्ट है, या पोर्ट 5392 ने जवाब देना बंद कर दिया है; डेटा फिर से आने पर रिकवर |
| Critical Nimble Alarm | ऐरे स्वास्थ्य | गंभीर | `hpenimble_alarm_open` को `severity=critical` पर फ़िल्टर, `description` के अनुसार Max, पिछले 10 मिनट | > 0 — ऐरे समूह में एक खुला अस्वीकृत गंभीर अलार्म है। हर अलार्म के लिए एक घटना; अलार्म स्वीकार या बंद होने पर रिकवर |
| Warning Nimble Alarm | ऐरे स्वास्थ्य | चेतावनी | `hpenimble_alarm_open` को `severity=warning` पर फ़िल्टर, `description` के अनुसार Max, पिछले 10 मिनट | > 0 — ऐरे समूह में एक खुला अस्वीकृत चेतावनी अलार्म है। हर अलार्म के लिए एक घटना; अलार्म स्वीकार या बंद होने पर रिकवर |
| Controller Unhealthy | हार्डवेयर | गंभीर | `hpenimble_controller_unhealthy`, `component` के अनुसार Max, पिछले 10 मिनट | > 0 — कोई कंट्रोलर ख़राब या विफल स्थिति, पावर सप्लाई, पंखा, थर्मल या NVDIMM समस्या रिपोर्ट करता है। हर कंट्रोलर के लिए एक घटना; फिर से स्वस्थ होने पर रिकवर |
| Controller Temperature Above 65 °C | हार्डवेयर | चेतावनी | `hpenimble_controller_temperature_celsius`, `component` के अनुसार Max, पिछले 10 मिनट | > 65 — किसी कंट्रोलर का तापमान सेंसर 65 °C से ऊपर बना रहता है; ≤ 58.5 पर रिकवर |
| Physical Drive Failed or Degraded | हार्डवेयर | गंभीर | `hpenimble_disk_unhealthy`, `component` के अनुसार Max, पिछले 10 मिनट | > 0 — कोई भौतिक SSD या HDD विफल, दोषपूर्ण या ख़राब है। हर ड्राइव के लिए एक घटना; बदले जाने या स्वस्थ होने पर रिकवर |
| Drive Shelf Unhealthy | हार्डवेयर | गंभीर | `hpenimble_shelf_unhealthy`, `component` के अनुसार Max, पिछले 10 मिनट | > 0 — कोई हेड या एक्सपैंशन ड्राइव शेल्फ़ PSU, पंखा, थर्मल या एनक्लोज़र दोष रिपोर्ट करता है। हर शेल्फ़ के लिए एक घटना; स्वस्थ होने पर रिकवर |
| Network or FC Port Down | हार्डवेयर | चेतावनी | `hpenimble_port_offline`, `component` के अनुसार Max, पिछले 10 मिनट | > 0 — किसी कॉन्फ़िगर किए गए Ethernet इंटरफ़ेस या Fibre Channel पोर्ट का लिंक टूट गया है। अनकॉन्फ़िगर किए गए पोर्ट को अनदेखा किया जाता है। हर पोर्ट के लिए एक घटना; लिंक वापस आने पर रिकवर |
| Array Capacity Above 80% | क्षमता | चेतावनी | `hpenimble_array_capacity_used_percent`, Max, पिछले 15 मिनट | > 80 — समूह में उपयोग योग्य स्टोरेज क्षमता 80% से अधिक है; ≤ 72 पर रिकवर |
| Array Capacity Above 90% | क्षमता | गंभीर | `hpenimble_array_capacity_used_percent`, Max, पिछले 15 मिनट | > 90 — समूह में उपयोग योग्य स्टोरेज क्षमता 90% से अधिक है; ≤ 81 पर रिकवर |
| Pool Capacity Above 85% | क्षमता | चेतावनी | `hpenimble_pool_capacity_used_percent`, `pool` के अनुसार Max, पिछले 15 मिनट | > 85 — कोई स्टोरेज पूल 85% उपयोग योग्य क्षमता से अधिक हो गया है। हर पूल के लिए एक घटना; ≤ 76.5 पर रिकवर |
| Replication Partner Unhealthy | रेप्लिकेशन | गंभीर | `hpenimble_partner_unhealthy`, `partner` के अनुसार Max, पिछले 10 मिनट | > 0 — कोई रेप्लिकेशन पार्टनर पहुँच से बाहर है, रुका हुआ है या सिंक त्रुटि रिपोर्ट कर रहा है। हर पार्टनर के लिए एक घटना; पहुँच योग्य और सिंक होने पर रिकवर |
| High Read Latency | प्रदर्शन | चेतावनी | `hpenimble_array_latency_usec` को `operation=read` पर फ़िल्टर, Avg, पिछले 15 मिनट | > 10000 µs (10 ms) — 15 मिनट में ऐरे की रीड लेटेंसी का औसत 10 ms से अधिक है; ≤ 9000 पर रिकवर |
| High Write Latency | प्रदर्शन | चेतावनी | `hpenimble_array_latency_usec` को `operation=write` पर फ़िल्टर, Avg, पिछले 15 मिनट | > 10000 µs (10 ms) — 15 मिनट में ऐरे की राइट लेटेंसी का औसत 10 ms से अधिक है; ≤ 9000 पर रिकवर |

**गंभीरता** वह लेबल है जो पिकर दिखाता है। टेम्पलेट जो घटना और अलर्ट बनाता है, वे आपके प्रोजेक्ट की सबसे गंभीर घटना और अलर्ट गंभीरता से शुरू होते हैं; उन्हें मानदंड में बदलें।

- **Array Stopped Reporting** प्लेटफ़ॉर्म की पहचान सीरीज़ गिनता है (`purefa_info` या `purefb_info`, जिसे एजेंट द्वारा स्क्रेप किया जाने वाला हर एंडपॉइंट हर स्क्रेप पर एक्सपोर्ट करता है, या `powermax_array_info`, जिसे हर PowerMax संग्रह लिखता है); PowerScale की पहचान सीरीज़ `powerscale_cluster_health` है, जिसे एजेंट क्लस्टर के अपने पोल में हर मिनट भेजता है। जब डेटा रुक जाता है, तो बाकी टेम्पलेट के पास तुलना करने के लिए कुछ नहीं होता और वे अपनी आखिरी स्थिति बनाए रखते हैं, इसलिए यही टेम्पलेट आपको बताता है।
- **खुले अलर्ट और हार्डवेयर स्थितियाँ Max का उपयोग करती हैं**, ऐसी सीरीज़ का जो तभी तक मौजूद रहती है जब तक अलर्ट खुला है या कंपोनेंट उस स्थिति में है, इसलिए स्थिति पूरी 5 मिनट की विंडो में दिखने के बाद थ्रेशोल्ड पार करती है।
- **हर प्रति-ऑब्जेक्ट टेम्पलेट ऑब्जेक्ट के अपने लेबल से समूहित करता है** (`summary`, `component_name`, `host`, `local_pod`, `name`, और PowerMax पर `description`, `component`, `srp`, `srdf_group` और `storage_group`, और PowerScale के `node`, `drive`, `quota` और `protocol`), इसलिए हर प्रभावित ऑब्जेक्ट के लिए एक घटना ट्रिगर होती है, और घटना उसका नाम बताती है।
- **लेटेंसी टेम्पलेट Avg का उपयोग करते हैं**, ऐरे के अपने प्रति-ऑपरेशन औसत का, और क्षमता टेम्पलेट उसके अपने उपयोग प्रतिशत का **अधिकतम**। लेटेंसी माइक्रोसेकंड में और क्षमता प्रतिशत में पिन है।
- **Hardware Component Unhealthy हर कंपोनेंट के लिए Min का उपयोग करता है**: स्वस्थ होने पर उसका स्वास्थ्य 1 होता है और न होने पर 0 पर गिर जाता है।

हर वॉल्यूम की लेटेंसी के लिए कोई FlashArray टेम्पलेट नहीं है, क्योंकि सही थ्रेशोल्ड वर्कलोड पर निर्भर करता है: इसे कैटलॉग से `name` पर ग्रुप-बाय के साथ बनाएँ। क्षमता के पूर्वानुमान को थ्रेशोल्ड के बजाय वृद्धि के रुझान की ज़रूरत होती है, और ड्राइव के घिसाव के लिए अलर्ट करने लायक कोई सीरीज़ नहीं है।

## इकट्ठा किए गए मेट्रिक्स

एजेंट वह सब भेजता है जो ऐरे एक्सपोर्ट करता है, और प्रोब वह सब जो वह PowerMax से पढ़ता है, एक ही इकाइयों में (Unisphere के मिलीसेकंड माइक्रोसेकंड के रूप में, उसके MB प्रति सेकंड बाइट प्रति सेकंड के रूप में); नीचे की सीरीज़ वह कैटलॉग हैं जो मॉनिटर फ़ॉर्म देता है। हर मान एक गेज है जिसे ऐरे खुद गिनता है - लेटेंसी प्रति ऑपरेशन माइक्रोसेकंड हैं और थ्रूपुट प्रति सेकंड है - इसलिए किसी रेट गणना की ज़रूरत नहीं। **फ़िल्टर** वह लेबल फ़िल्टर है जो सीरीज़ को वह अर्थ देता है जो उसकी पंक्ति बताती है; फ़ॉर्म इसे आपके लिए लागू करता है।

### ऐरे स्वास्थ्य

| मेट्रिक | फ़िल्टर | प्लेटफ़ॉर्म | इकाई | विवरण |
| --- | --- | --- | --- | --- |
| `purefa_alerts_open` | — | FlashArray | `count` | ऐरे पर हर खुले अलर्ट के लिए एक सीरीज़ (मान 1), लेबल `severity` (`critical`, `warning`, `info`, `hidden`), `category`, `code`, `component_type` और `summary` के साथ |
| `purefb_alerts_open` | — | FlashBlade | `count` | FlashBlade पर हर खुले अलर्ट के लिए एक सीरीज़ (मान 1), लेबल `severity` (`info`, `warning`, `critical`), `code`, `component_name`, `component_type`, `summary` और `kburl` (Pure का नॉलेज-बेस लेख) के साथ |
| `powerstore_cluster` | — | PowerStore | `count` | जब तक PowerStore क्लस्टर Configured (बना हुआ और सेवा दे रहा) है तब तक 1, किसी भी दूसरी स्थिति में 0: Configuring, Expanding, Removing, Clustering_Failed या Unconfigured। |
| `netapp_cluster_new_status` | — | ONTAP | — | जब तक ONTAP क्लस्टर को स्वस्थ बताता है तब तक 1; यही यह भी बताता है कि एजेंट अब भी उसे पढ़ रहा है |
| `netapp_cluster_subsystem_outstanding_alerts` | — | ONTAP | `count` | ONTAP के हर स्वास्थ्य सबसिस्टम में खुले अलर्ट, `subsystem` के अनुसार |
| `netapp_health_support_alerts` | — | ONTAP | `count` | ONTAP के सिस्टम स्वास्थ्य मॉनिटर के हर खुले अलर्ट के लिए एक सीरीज़, जब तक वह खुला है |
| `netapp_ems_events` | — | ONTAP | `count` | हर EMS इवेंट के लिए एक सीरीज़, उस पोल के लिए जिसने उसे इकट्ठा किया; जोड़ी वाले इवेंट के क्लियर होने पर उसे एक बार फिर 0 के रूप में एक्सपोर्ट किया जाता है |
| `powermax_alert_open` | — | PowerMax | `count` | Unisphere में ऐरे के लिए खुले हर अलर्ट के लिए एक सीरीज़ (मान 1): स्वीकार नहीं किया गया, क्लियर नहीं हुआ, और Minor या उससे गंभीर। इसका severity लेबल critical (Critical और Fatal) या warning (Warning और Minor) होता है; इसके alert_type, object और description लेबल बताते हैं कि यह किस बारे में है। Unisphere में अलर्ट स्वीकार करें और सीरीज़ हट जाएगी |
| `powermax_array_health_score` | — | PowerMax | `score` | Unisphere के अनुसार ऐरे का स्वास्थ्य स्कोर, 0 से 100 तक, हर health_metric के लिए: कुल, और हर वह क्षेत्र जिसे यह स्कोर करता है (क्षमता, कॉन्फ़िगरेशन, परफ़ॉर्मेंस, सेवा स्तर अनुपालन) |
| `powermax_array_performance_collection` | — | PowerMax | `count` | जब Unisphere ऐरे का 5-मिनट वाला परफ़ॉर्मेंस डेटा इकट्ठा करता है तब 1, और जब नहीं करता तब 0। इसके बंद होने पर भी OneUptime ऐरे की इन्वेंटरी और अलर्ट दिखाता है, लेकिन परफ़ॉर्मेंस का कोई चार्ट नहीं बनाता। इसे Unisphere में Settings > Performance > System Registrations पर चालू करें |
| `powerscale_cluster_health` | — | PowerScale | — | OneFS क्लस्टर के लिए जो स्वास्थ्य बताता है: 0 का अर्थ OK, 1 का अर्थ ध्यान देने की ज़रूरत, 2 का अर्थ डाउन और 3 का अर्थ अमान्य। कोई भी बदलाव देखने के लिए अधिकतम लें |
| `powerscale_cluster_offline_nodes` | — | PowerScale | `count` | क्लस्टर के कितने नोड ऑफ़लाइन हैं; `offline_nodes` लेबल उनके लॉजिकल नोड नंबर बताता है |
| `hpewsapi_alert_open` | — | 3PAR / Primera / Alletra | `count` | WSAPI पर ऐरे द्वारा रिपोर्ट किए गए हर खुले अस्वीकृत अलर्ट के लिए एक सीरीज़ (मान 1), Minor या उससे गंभीर, `severity`, `component`, `message_code` और `description` लेबल के साथ |
| `hpewsapi_array_performance_collection` | — | 3PAR / Primera / Alletra | `count` | जब ऐरे से System Reporter का हाई-रेज़ोल्यूशन परफ़ॉर्मेंस डेटा पढ़ा गया तब 1, और जब यह अनुपलब्ध हो या कोई सैंपल न लौटाए तब 0 |
| `hpewsapi_cpg_not_normal` | — | 3PAR / Primera / Alletra | `count` | हर उस Common Provisioning Group के लिए एक सीरीज़ जिसकी स्थिति ख़राब या विफल है (मान 1), उसके `cpg` लेबल के अनुसार |
| `hpenimble_alarm_open` | — | Alletra 6000 / Nimble | `count` | Nimble OS REST API पर रिपोर्ट किए गए हर खुले अस्वीकृत अलार्म के लिए एक सीरीज़ (मान 1), चेतावनी या गंभीर, `severity`, `category`, `object_name` और `description` लेबल के साथ |

### क्षमता

| मेट्रिक | फ़िल्टर | प्लेटफ़ॉर्म | इकाई | विवरण |
| --- | --- | --- | --- | --- |
| `purefa_array_space_utilization` | — | FlashArray | `%` | ऐरे की उपयोग योग्य क्षमता का उपयोग में हिस्सा। Pure खुद 80%, 90% और 100% पर क्षमता अलर्ट उठाता है |
| `purefa_array_space_bytes` | `space=capacity` | FlashArray | `bytes` | ऐरे की उपयोग योग्य क्षमता |
| `purefa_array_space_bytes` | `space=empty` | FlashArray | `bytes` | अप्रयुक्त क्षमता — ऐरे कब भरेगा, इसका अनुमान लगाने के लिए इसका रुझान देखें |
| `purefa_array_space_bytes` | `space=snapshots` | FlashArray | `bytes` | केवल स्नैपशॉट से घिरी भौतिक जगह; तेज़ वृद्धि का मतलब आमतौर पर है कि कोई प्रोटेक्शन ग्रुप योजना से ज़्यादा स्नैपशॉट रख रहा है |
| `purefa_array_space_data_reduction_ratio` | — | FlashArray | `ratio` | पूरे ऐरे में डीडुप्लिकेशन और कम्प्रेशन, जैसे 4.2:1 के लिए 4.2। लगातार गिरावट का मतलब है कि नया डेटा ठीक से कम नहीं हो रहा |
| `purefb_array_space_utilization` | `type=array` | FlashBlade | `%` | FlashBlade की उपयोग योग्य क्षमता का उपयोग में हिस्सा |
| `purefb_array_space_bytes` | `type=array`, `space=empty` | FlashBlade | `bytes` | FlashBlade की अप्रयुक्त क्षमता |
| `purefb_array_space_data_reduction_ratio` | `type=array` | FlashBlade | `ratio` | पूरे FlashBlade में डेटा रिडक्शन |
| `powerstore_cap_physical_used_percent` | — | PowerStore | `%` | हर अप्लायंस की फ़िज़िकल क्षमता का उपयोग में हिस्सा, प्रतिशत में: उसका फ़िज़िकल उपयोग भाग उसकी कुल फ़िज़िकल क्षमता, PowerStore के दैनिक स्पेस रोलअप से। PowerStore 70% से अपने क्षमता अलर्ट उठाता है। appliance_id के अनुसार समूहित करें। |
| `powerstore_cap_last_physical_total` | — | PowerStore | `bytes` | हर अप्लायंस की उपयोग योग्य फ़िज़िकल क्षमता बाइट में। |
| `powerstore_cap_last_physical_used` | — | PowerStore | `bytes` | हर अप्लायंस द्वारा इस्तेमाल की गई फ़िज़िकल क्षमता बाइट में, डीडुप्लिकेशन और कम्प्रेशन के बाद। अप्लायंस कब भरेगा, इसका अनुमान लगाने के लिए इसका ट्रेंड देखें। |
| `powerstore_cap_last_logical_provisioned` | — | PowerStore | `bytes` | हर अप्लायंस पर प्रावधानित लॉजिकल क्षमता बाइट में: उसमें मौजूद हर वॉल्यूम, फ़ाइल सिस्टम और vVol का आकार, जो उसकी फ़िज़िकल क्षमता से काफ़ी ज़्यादा हो सकता है। |
| `powerstore_cap_last_logical_used` | — | PowerStore | `bytes` | होस्ट द्वारा हर अप्लायंस में लिखा गया डेटा बाइट में, डीडुप्लिकेशन और कम्प्रेशन से पहले। |
| `powerstore_cap_last_data_reduction` | — | PowerStore | `ratio` | हर अप्लायंस पर डीडुप्लिकेशन और कम्प्रेशन, उदाहरण के लिए 3.4:1 के लिए 3.4। लगातार गिरावट का मतलब है कि नया लिखा गया डेटा ठीक से कम नहीं हो रहा: एन्क्रिप्टेड या पहले से कम्प्रेस किया गया डेटा। |
| `powerstore_cap_last_efficiency_ratio` | — | PowerStore | `ratio` | हर अप्लायंस की कुल दक्षता: डेटा रिडक्शन के साथ स्नैपशॉट और थिन प्रोविज़निंग से हुई बचत। |
| `netapp_aggr_space_used_percent` | — | ONTAP | `%` | हर एग्रीगेट की उपयोग योग्य जगह का उपयोग में हिस्सा — `aggr` से समूहित करें |
| `netapp_aggr_space_total` | — | ONTAP | `bytes` | हर एग्रीगेट की उपयोग योग्य जगह; क्लस्टर की क्षमता इनका योग है |
| `netapp_aggr_space_used` | — | ONTAP | `bytes` | हर एग्रीगेट की उपयोग में या आरक्षित जगह |
| `netapp_aggr_space_available` | — | ONTAP | `bytes` | हर एग्रीगेट पर बची जगह — वह कब भरेगा, इसका अनुमान लगाने के लिए इसका रुझान देखें |
| `netapp_aggr_inode_used_percent` | — | ONTAP | `%` | हर एग्रीगेट की फ़ाइलों (inode) का उपयोग में हिस्सा |
| `netapp_aggr_new_status` | — | ONTAP | — | जब तक एग्रीगेट ऑनलाइन है तब तक 1 |
| `netapp_aggr_logical_used_wo_snapshots_flexclones` | — | ONTAP | `bytes` | स्टोरेज एफ़िशिएंसी के बिना हर एग्रीगेट का डेटा कितनी जगह लेता, स्नैपशॉट और FlexClone को छोड़कर |
| `netapp_aggr_physical_used_wo_snapshots_flexclones` | — | ONTAP | `bytes` | स्टोरेज एफ़िशिएंसी के बाद हर एग्रीगेट का डेटा डिस्क पर कितनी जगह लेता है |
| `powermax_array_capacity_used_percent` | — | PowerMax | `%` | ऐरे की उपयोग योग्य क्षमता का उपयोग में हिस्सा, प्रतिशत में, उसके सभी स्टोरेज रिसोर्स पूल में |
| `powermax_array_capacity_usable_bytes` | — | PowerMax | `bytes` | ऐरे की उपयोग योग्य क्षमता, बाइट में, जैसा Unisphere रिपोर्ट करता है |
| `powermax_array_capacity_used_bytes` | — | PowerMax | `bytes` | ऐरे की उपयोग में आ रही उपयोग योग्य क्षमता, बाइट में |
| `powermax_array_capacity_subscribed_bytes` | — | PowerMax | `bytes` | ऐरे पर हर थिन वॉल्यूम की क्षमता, बाइट में: होस्ट से जितना वादा किया गया, जो उपयोग योग्य क्षमता से ज़्यादा हो सकता है |
| `powermax_array_data_reduction_ratio` | — | PowerMax | `ratio` | होस्ट द्वारा लिखा गया डेटा कम्प्रेशन और डीडुप्लिकेशन के बाद घेरी जाने वाली जगह से कितने गुना बड़ा है, जैसा Unisphere रिपोर्ट करता है |
| `powermax_srp_capacity_used_percent` | — | PowerMax | `%` | हर स्टोरेज रिसोर्स पूल की उपयोग योग्य क्षमता का उपयोग में हिस्सा, प्रतिशत में, उसके srp लेबल के अनुसार। भर जाने वाला पूल अपने हर स्टोरेज समूह के लिए नए राइट लेना बंद कर देता है |
| `powermax_srp_capacity_used_bytes` | — | PowerMax | `bytes` | हर स्टोरेज रिसोर्स पूल की उपयोग में आ रही उपयोग योग्य क्षमता, बाइट में, उसके srp लेबल के अनुसार |
| `powerscale_ifs_used_percent` | — | PowerScale | `%` | क्लस्टर की क्षमता का वह हिस्सा जो अब लिखने के लिए उपलब्ध नहीं है: जो उपयोग में है, और साथ में वह जगह जो OneFS वर्चुअल हॉट स्पेयर के लिए बचाकर रखता है |
| `powerscale_ifs_available_bytes` | — | PowerScale | `bytes` | `/ifs` पर लिखने के लिए अभी उपलब्ध जगह |
| `powerscale_ifs_used_bytes` | — | PowerScale | `bytes` | `/ifs` पर उपयोग में जगह, जैसे OneFS उसे गिनता है |
| `powerscale_ifs_total_bytes` | — | PowerScale | `bytes` | पूरे क्लस्टर में `/ifs` का आकार |
| `powerscale_quota_used_percent` | — | PowerScale | `%` | हर कोटा का उपयोग उसकी हार्ड सीमा के हिस्से के रूप में, या हार्ड सीमा न होने पर उसकी सॉफ़्ट सीमा के हिस्से के रूप में (कौन-सी, यह `limit` लेबल बताता है) — `quota` से समूहित करें |
| `powerscale_quota_usage_bytes` | — | PowerScale | `bytes` | हर कोटा में क्या है, जैसे OneFS उसे कोटा में गिनता है |
| `hpewsapi_array_capacity_used_percent` | — | 3PAR / Primera / Alletra | `%` | ऐरे की कुल उपयोग-योग्य क्षमता का वर्तमान में आवंटित हिस्सा, प्रतिशत में |
| `hpewsapi_array_capacity_total_bytes` | — | 3PAR / Primera / Alletra | `bytes` | सभी ड्राइव टियर में ऐरे की कुल क्षमता, बाइट में |
| `hpewsapi_array_capacity_used_bytes` | — | 3PAR / Primera / Alletra | `bytes` | वॉल्यूम, CPG और सिस्टम मेटाडेटा में आवंटित क्षमता, बाइट में |
| `hpewsapi_array_capacity_free_bytes` | — | 3PAR / Primera / Alletra | `bytes` | ऐरे पर शेष अनावंटित खाली क्षमता, बाइट में |
| `hpewsapi_array_capacity_failed_bytes` | — | 3PAR / Primera / Alletra | `bytes` | विफल ड्राइव या चंकलेट के कारण अनुपलब्ध भौतिक क्षमता, बाइट में |
| `hpewsapi_array_data_reduction_ratio` | — | 3PAR / Primera / Alletra | `ratio` | ऐरे द्वारा रिपोर्ट किया गया संयुक्त डी-डुप्लिकेशन और कम्प्रेशन अनुपात |
| `hpewsapi_array_compaction_ratio` | — | 3PAR / Primera / Alletra | `ratio` | ऐरे द्वारा रिपोर्ट किया गया थिन प्रोविज़निंग और ज़ीरो-डिटेक्शन कॉम्पैक्शन अनुपात |
| `hpewsapi_cpg_capacity_used_percent` | — | 3PAR / Primera / Alletra | `%` | हर Common Provisioning Group की वृद्धि सीमा (या आवंटित पूल आकार) का वर्तमान में उपयोग किया गया हिस्सा, उसके `cpg` लेबल के अनुसार |
| `hpewsapi_cpg_capacity_used_bytes` | — | 3PAR / Primera / Alletra | `bytes` | हर Common Provisioning Group में उपयोगकर्ता, स्नैपशॉट और एडमिन आवंटन में उपयोग किया गया स्थान, उसके `cpg` लेबल के अनुसार |
| `hpewsapi_cpg_capacity_total_bytes` | — | 3PAR / Primera / Alletra | `bytes` | हर Common Provisioning Group को आवंटित कुल स्थान, उसके `cpg` लेबल के अनुसार |
| `hpenimble_array_capacity_used_percent` | — | Alletra 6000 / Nimble | `%` | समूह में कम्प्रेस्ड वॉल्यूम और स्नैपशॉट द्वारा वर्तमान में उपयोग की गई उपयोग योग्य क्षमता का हिस्सा, प्रतिशत में |
| `hpenimble_array_capacity_total_bytes` | — | Alletra 6000 / Nimble | `bytes` | ऐरे समूह की कुल उपयोग योग्य स्टोरेज क्षमता, बाइट में |
| `hpenimble_array_capacity_used_bytes` | — | Alletra 6000 / Nimble | `bytes` | समूह में कम्प्रेस्ड वॉल्यूम और स्नैपशॉट द्वारा उपयोग की गई भौतिक क्षमता, बाइट में |
| `hpenimble_array_capacity_free_bytes` | — | Alletra 6000 / Nimble | `bytes` | समूह में नए राइट के लिए उपलब्ध शेष उपयोग योग्य क्षमता, बाइट में |
| `hpenimble_array_snapshot_used_bytes` | — | Alletra 6000 / Nimble | `bytes` | समूह में स्नैपशॉट द्वारा उपयोग की गई कम्प्रेस्ड भौतिक क्षमता, बाइट में |
| `hpenimble_array_data_reduction_ratio` | — | Alletra 6000 / Nimble | `ratio` | समूह में संयुक्त डीडुप्लिकेशन और कम्प्रेशन डेटा रिडक्शन अनुपात |
| `hpenimble_array_compression_ratio` | — | Alletra 6000 / Nimble | `ratio` | समूह में इनलाइन कम्प्रेशन अनुपात |
| `hpenimble_array_dedupe_ratio` | — | Alletra 6000 / Nimble | `ratio` | समूह में इनलाइन डीडुप्लिकेशन अनुपात |
| `hpenimble_pool_capacity_used_percent` | — | Alletra 6000 / Nimble | `%` | हर स्टोरेज पूल की उपयोग योग्य क्षमता का वर्तमान में उपयोग किया गया हिस्सा, उसके `pool` लेबल के अनुसार |
| `hpenimble_pool_capacity_total_bytes` | — | Alletra 6000 / Nimble | `bytes` | हर स्टोरेज पूल की कुल उपयोग योग्य क्षमता, उसके `pool` लेबल के अनुसार |
| `hpenimble_pool_capacity_used_bytes` | — | Alletra 6000 / Nimble | `bytes` | हर स्टोरेज पूल में उपयोग की गई भौतिक क्षमता, उसके `pool` लेबल के अनुसार |

### प्रदर्शन

| मेट्रिक | फ़िल्टर | प्लेटफ़ॉर्म | इकाई | विवरण |
| --- | --- | --- | --- | --- |
| `purefa_array_performance_latency_usec` | `dimension=usec_per_read_op` | FlashArray | `µs` | होस्ट को दिखने वाली औसत रीड लेटेंसी; FlashArray रीड आमतौर पर 1 ms से काफ़ी कम में पूरी होती है |
| `purefa_array_performance_latency_usec` | `dimension=usec_per_write_op` | FlashArray | `µs` | होस्ट को दिखने वाली औसत राइट लेटेंसी |
| `purefa_array_performance_latency_usec` | `dimension=usec_per_mirrored_write_op` | FlashArray | `µs` | स्ट्रेच्ड ActiveCluster पॉड पर औसत राइट लेटेंसी, पार्टनर ऐरे तक राउंड ट्रिप समेत |
| `purefa_array_performance_latency_usec` | `dimension=san_usec_per_read_op` | FlashArray | `µs` | रीड SAN में कितना समय बिताती है; ऊँची SAN लेटेंसी और कम सर्विस लेटेंसी फ़ैब्रिक या होस्ट की ओर इशारा करती है |
| `purefa_array_performance_throughput_iops` | `dimension=reads_per_sec` | FlashArray | `ops/s` | प्रति सेकंड रीड ऑपरेशन |
| `purefa_array_performance_throughput_iops` | `dimension=writes_per_sec` | FlashArray | `ops/s` | प्रति सेकंड राइट ऑपरेशन |
| `purefa_array_performance_bandwidth_bytes` | `dimension=read_bytes_per_sec` | FlashArray | `bytes/s` | प्रति सेकंड पढ़े गए बाइट |
| `purefa_array_performance_bandwidth_bytes` | `dimension=write_bytes_per_sec` | FlashArray | `bytes/s` | प्रति सेकंड लिखे गए बाइट |
| `purefa_array_performance_queue_depth_ops` | — | FlashArray | `ops` | ऐरे पर क्यू में ऑपरेशन; बढ़ती लेटेंसी के साथ बढ़ती क्यू का मतलब है कि होस्ट उससे ज़्यादा भेज रहे हैं जितना ऐरे संभाल सकता है |
| `purefa_array_performance_average_bytes` | `dimension=bytes_per_op` | FlashArray | `bytes` | एक ऑपरेशन का औसत आकार — बड़ा I/O बिना कुछ गलत हुए लेटेंसी बढ़ाता है |
| `purefb_array_performance_latency_usec` | `dimension=usec_per_read_op`, `protocol=all` | FlashBlade | `µs` | सभी प्रोटोकॉल में औसत रीड लेटेंसी |
| `purefb_array_performance_latency_usec` | `dimension=usec_per_write_op`, `protocol=all` | FlashBlade | `µs` | सभी प्रोटोकॉल में औसत राइट लेटेंसी |
| `purefb_array_performance_throughput_iops` | `dimension=reads_per_sec`, `protocol=all` | FlashBlade | `ops/s` | सभी प्रोटोकॉल में प्रति सेकंड रीड ऑपरेशन |
| `purefb_array_performance_throughput_iops` | `dimension=writes_per_sec`, `protocol=all` | FlashBlade | `ops/s` | सभी प्रोटोकॉल में प्रति सेकंड राइट ऑपरेशन |
| `purefb_array_performance_bandwidth_bytes` | `dimension=read_bytes_per_sec`, `protocol=all` | FlashBlade | `bytes/s` | सभी प्रोटोकॉल में प्रति सेकंड पढ़े गए बाइट |
| `purefb_array_performance_bandwidth_bytes` | `dimension=write_bytes_per_sec`, `protocol=all` | FlashBlade | `bytes/s` | सभी प्रोटोकॉल में प्रति सेकंड लिखे गए बाइट |
| `powerstore_perf_avg_read_latency` | — | PowerStore | `µs` | हर अप्लायंस पर रीड की औसत लेटेंसी, माइक्रोसेकंड में, PowerStore के नवीनतम पाँच मिनट के सैंपल पर। PowerStore के रीड आमतौर पर 1 ms से काफ़ी कम में पूरे होते हैं। |
| `powerstore_perf_avg_write_latency` | — | PowerStore | `µs` | हर अप्लायंस पर राइट की औसत लेटेंसी, माइक्रोसेकंड में। |
| `powerstore_perf_avg_read_iops` | — | PowerStore | `ops/s` | हर अप्लायंस पर प्रति सेकंड रीड ऑपरेशन। |
| `powerstore_perf_avg_write_iops` | — | PowerStore | `ops/s` | हर अप्लायंस पर प्रति सेकंड राइट ऑपरेशन। |
| `powerstore_perf_avg_read_bandwidth` | — | PowerStore | `bytes/s` | हर अप्लायंस पर प्रति सेकंड पढ़े गए बाइट। |
| `powerstore_perf_avg_write_bandwidth` | — | PowerStore | `bytes/s` | हर अप्लायंस पर प्रति सेकंड लिखे गए बाइट। |
| `powerstore_perf_avg_io_workload_cpu_utilization` | — | PowerStore | `%` | हर अप्लायंस द्वारा स्टोरेज I/O के लिए रखे गए CPU कोर में से व्यस्त हिस्सा, प्रतिशत में। लगातार ऊँचे मान का मतलब है कि अप्लायंस उस लोड के करीब है जिसे वह संभाल सकता है। |
| `netapp_cluster_read_latency` | — | ONTAP | `µs` | पूरे क्लस्टर में औसत रीड लेटेंसी |
| `netapp_cluster_write_latency` | — | ONTAP | `µs` | पूरे क्लस्टर में औसत राइट लेटेंसी |
| `netapp_cluster_read_ops` | — | ONTAP | `ops/s` | पूरे क्लस्टर में प्रति सेकंड रीड ऑपरेशन |
| `netapp_cluster_write_ops` | — | ONTAP | `ops/s` | पूरे क्लस्टर में प्रति सेकंड राइट ऑपरेशन |
| `netapp_cluster_total_ops` | — | ONTAP | `ops/s` | पूरे क्लस्टर में प्रति सेकंड हर तरह के ऑपरेशन, मेटाडेटा समेत |
| `netapp_cluster_read_data` | — | ONTAP | `bytes/s` | पूरे क्लस्टर में प्रति सेकंड पढ़े गए बाइट |
| `netapp_cluster_write_data` | — | ONTAP | `bytes/s` | पूरे क्लस्टर में प्रति सेकंड लिखे गए बाइट |
| `netapp_aggr_read_latency` | — | ONTAP | `µs` | हर एग्रीगेट पर औसत रीड लेटेंसी |
| `netapp_aggr_write_latency` | — | ONTAP | `µs` | हर एग्रीगेट पर औसत राइट लेटेंसी |
| `netapp_aggr_read_ops` | — | ONTAP | `ops/s` | हर एग्रीगेट पर प्रति सेकंड रीड ऑपरेशन |
| `netapp_aggr_write_ops` | — | ONTAP | `ops/s` | हर एग्रीगेट पर प्रति सेकंड राइट ऑपरेशन |
| `netapp_svm_vol_read_latency` | — | ONTAP | `µs` | हर SVM के वॉल्यूम पर औसत रीड लेटेंसी |
| `netapp_svm_vol_write_latency` | — | ONTAP | `µs` | हर SVM के वॉल्यूम पर औसत राइट लेटेंसी |
| `netapp_svm_vol_read_ops` | — | ONTAP | `ops/s` | हर SVM के वॉल्यूम पर प्रति सेकंड रीड ऑपरेशन |
| `netapp_svm_vol_write_ops` | — | ONTAP | `ops/s` | हर SVM के वॉल्यूम पर प्रति सेकंड राइट ऑपरेशन |
| `netapp_svm_vol_read_data` | — | ONTAP | `bytes/s` | हर SVM के वॉल्यूम से प्रति सेकंड पढ़े गए बाइट |
| `netapp_svm_vol_write_data` | — | ONTAP | `bytes/s` | हर SVM के वॉल्यूम में प्रति सेकंड लिखे गए बाइट |
| `powermax_array_response_time_usec` | `operation=read` | PowerMax | `µs` | ऐरे पर होस्ट के एक रीड में लगने वाला औसत समय, माइक्रोसेकंड में, Unisphere के पिछले 5-मिनट अंतराल के दौरान (operation read) |
| `powermax_array_response_time_usec` | `operation=write` | PowerMax | `µs` | ऐरे पर होस्ट के एक राइट में लगने वाला औसत समय, माइक्रोसेकंड में, Unisphere के पिछले 5-मिनट अंतराल के दौरान (operation write) |
| `powermax_array_read_iops` | — | PowerMax | `ops/s` | ऐरे पर प्रति सेकंड होस्ट रीड: Unisphere के होस्ट IO गुणा उनमें रीड का हिस्सा |
| `powermax_array_write_iops` | — | PowerMax | `ops/s` | ऐरे पर प्रति सेकंड होस्ट राइट: Unisphere के होस्ट IO गुणा उनमें राइट का हिस्सा |
| `powermax_array_read_throughput_bytes` | — | PowerMax | `bytes/s` | होस्ट ऐरे से प्रति सेकंड जितने बाइट पढ़ते हैं |
| `powermax_array_write_throughput_bytes` | — | PowerMax | `bytes/s` | होस्ट ऐरे पर प्रति सेकंड जितने बाइट लिखते हैं |
| `powermax_array_cache_hit_percent` | — | PowerMax | `%` | होस्ट I/O का वह हिस्सा जिसका जवाब ऐरे ने कैश से दिया, प्रतिशत में |
| `powermax_array_write_pending_percent` | — | PowerMax | `%` | ऐरे के कैश का वह हिस्सा जिसमें ऐसे राइट हैं जो अभी उसकी ड्राइव पर डीस्टेज नहीं हुए, प्रतिशत में। ऐरे की सीमा के पास यह होस्ट राइट को धीमा कर देता है |
| `powermax_array_frontend_busy_percent` | — | PowerMax | `%` | होस्ट को सेवा देने वाले डायरेक्टर कितने व्यस्त हैं, प्रतिशत में |
| `powermax_array_backend_busy_percent` | — | PowerMax | `%` | ड्राइव को सेवा देने वाले डायरेक्टर कितने व्यस्त हैं, प्रतिशत में |
| `powermax_array_srdf_busy_percent` | — | PowerMax | `%` | दूसरे ऐरे पर रेप्लिकेट करने वाले डायरेक्टर कितने व्यस्त हैं, प्रतिशत में |
| `powermax_srp_response_time_usec` | — | PowerMax | `µs` | हर स्टोरेज रिसोर्स पूल में एक I/O में लगने वाला औसत समय, माइक्रोसेकंड में, उसके srp लेबल के अनुसार |
| `powerscale_cluster_ifs_read_bytes_per_second` | — | PowerScale | `bytes/s` | पूरे क्लस्टर में `/ifs` से प्रति सेकंड पढ़े गए बाइट |
| `powerscale_cluster_ifs_write_bytes_per_second` | — | PowerScale | `bytes/s` | पूरे क्लस्टर में `/ifs` में प्रति सेकंड लिखे गए बाइट |
| `powerscale_cluster_network_in_bytes_per_second` | — | PowerScale | `bytes/s` | क्लस्टर के फ़्रंट-एंड पोर्ट प्रति सेकंड जितने बाइट प्राप्त करते हैं |
| `powerscale_cluster_network_out_bytes_per_second` | — | PowerScale | `bytes/s` | क्लस्टर के फ़्रंट-एंड पोर्ट प्रति सेकंड जितने बाइट भेजते हैं |
| `powerscale_cluster_cpu_busy_percent` | — | PowerScale | `%` | इस्तेमाल हो रहे CPU समय का हिस्सा, क्लस्टर के नोड पर औसत |
| `powerscale_protocol_latency_microseconds` | — | PowerScale | `µs` | हर नोड पर प्रति प्रोटोकॉल (NFS, SMB, HDFS, ...) एक ऑपरेशन में लगने वाला औसत समय; अधिकतम सबसे धीमा नोड है — `protocol` या `node` से समूहित करें |
| `powerscale_protocol_latency_max_microseconds` | — | PowerScale | `µs` | हर नोड पर प्रति प्रोटोकॉल सबसे धीमा अकेला ऑपरेशन |
| `powerscale_protocol_operations_per_second` | — | PowerScale | `ops/s` | हर नोड पर प्रति प्रोटोकॉल प्रति सेकंड ऑपरेशन; अधिकतम सबसे व्यस्त नोड है |
| `powerscale_protocol_in_bytes_per_second` | — | PowerScale | `bytes/s` | हर नोड पर हर प्रोटोकॉल से क्लाइंट प्रति सेकंड जितने बाइट भेजते हैं: राइट और अनुरोध |
| `powerscale_protocol_out_bytes_per_second` | — | PowerScale | `bytes/s` | हर नोड हर प्रोटोकॉल से क्लाइंट को प्रति सेकंड जितने बाइट भेजता है: रीड और जवाब |
| `hpewsapi_array_latency_usec` | `operation=read` | 3PAR / Primera / Alletra | `µs` | पूरे ऐरे में IOPS-भारित औसत होस्ट रीड सर्विस समय, माइक्रोसेकंड में, System Reporter से |
| `hpewsapi_array_latency_usec` | `operation=write` | 3PAR / Primera / Alletra | `µs` | पूरे ऐरे में IOPS-भारित औसत होस्ट राइट सर्विस समय, माइक्रोसेकंड में, System Reporter से |
| `hpewsapi_array_read_iops` | — | 3PAR / Primera / Alletra | `ops/s` | पूरे ऐरे में प्रति सेकंड कुल होस्ट रीड ऑपरेशन, System Reporter से |
| `hpewsapi_array_write_iops` | — | 3PAR / Primera / Alletra | `ops/s` | पूरे ऐरे में प्रति सेकंड कुल होस्ट राइट ऑपरेशन, System Reporter से |
| `hpewsapi_array_read_throughput_bytes` | — | 3PAR / Primera / Alletra | `bytes/s` | होस्ट द्वारा ऐरे से प्रति सेकंड पढ़े गए बाइट, System Reporter से |
| `hpewsapi_array_write_throughput_bytes` | — | 3PAR / Primera / Alletra | `bytes/s` | होस्ट द्वारा ऐरे पर प्रति सेकंड लिखे गए बाइट, System Reporter से |
| `hpewsapi_array_cpu_busy_percent` | — | 3PAR / Primera / Alletra | `%` | पूरे ऐरे में कंट्रोलर नोड का अधिकतम CPU उपयोग, प्रतिशत में, System Reporter से |
| `hpenimble_array_latency_usec` | `operation=read` | Alletra 6000 / Nimble | `µs` | पिछले 5 मिनट में पूरे ऐरे में IOPS-भारित औसत रीड लेटेंसी, माइक्रोसेकंड में |
| `hpenimble_array_latency_usec` | `operation=write` | Alletra 6000 / Nimble | `µs` | पिछले 5 मिनट में पूरे ऐरे में IOPS-भारित औसत राइट लेटेंसी, माइक्रोसेकंड में |
| `hpenimble_array_read_iops` | — | Alletra 6000 / Nimble | `ops/s` | पिछले 5 मिनट में पूरे ऐरे में प्रति सेकंड कुल रीड I/O ऑपरेशन |
| `hpenimble_array_write_iops` | — | Alletra 6000 / Nimble | `ops/s` | पिछले 5 मिनट में पूरे ऐरे में प्रति सेकंड कुल राइट I/O ऑपरेशन |
| `hpenimble_array_read_throughput_bytes` | — | Alletra 6000 / Nimble | `bytes/s` | पिछले 5 मिनट में पूरे ऐरे में कुल रीड बैंडविड्थ, बाइट प्रति सेकंड में |
| `hpenimble_array_write_throughput_bytes` | — | Alletra 6000 / Nimble | `bytes/s` | पिछले 5 मिनट में पूरे ऐरे में कुल राइट बैंडविड्थ, बाइट प्रति सेकंड में |

### वॉल्यूम

| मेट्रिक | फ़िल्टर | प्लेटफ़ॉर्म | इकाई | विवरण |
| --- | --- | --- | --- | --- |
| `purefa_volume_performance_latency_usec` | `dimension=usec_per_read_op` | FlashArray | `µs` | हर वॉल्यूम की औसत रीड लेटेंसी — `name` से समूहित करें |
| `purefa_volume_performance_latency_usec` | `dimension=usec_per_write_op` | FlashArray | `µs` | हर वॉल्यूम की औसत राइट लेटेंसी |
| `purefa_volume_performance_throughput_iops` | `dimension=reads_per_sec` | FlashArray | `ops/s` | हर वॉल्यूम के प्रति सेकंड रीड ऑपरेशन |
| `purefa_volume_performance_throughput_iops` | `dimension=writes_per_sec` | FlashArray | `ops/s` | हर वॉल्यूम के प्रति सेकंड राइट ऑपरेशन |
| `purefa_volume_performance_bandwidth_bytes` | `dimension=read_bytes_per_sec` | FlashArray | `bytes/s` | हर वॉल्यूम से प्रति सेकंड पढ़े गए बाइट |
| `purefa_volume_performance_bandwidth_bytes` | `dimension=write_bytes_per_sec` | FlashArray | `bytes/s` | हर वॉल्यूम में प्रति सेकंड लिखे गए बाइट |
| `purefa_volume_space_bytes` | `space=total_provisioned` | FlashArray | `bytes` | हर वॉल्यूम का आकार जैसा होस्ट उसे देखते हैं |
| `purefa_volume_space_bytes` | `space=total_physical` | FlashArray | `bytes` | डेटा रिडक्शन के बाद हर वॉल्यूम की उपयोग की गई भौतिक जगह |
| `purefa_volume_space_data_reduction_ratio` | — | FlashArray | `ratio` | हर वॉल्यूम का डेटा रिडक्शन अनुपात |
| `powerstore_volume_state` | — | PowerStore | `count` | जब तक वॉल्यूम Ready है तब तक 1, जब तक वह Initializing, Offline है या नष्ट किया जा रहा है तब तक 0। जिस वॉल्यूम तक होस्ट नहीं पहुँच पा रहे, उसे ढूँढ़ने के लिए name के अनुसार समूहित करें। |
| `powerstore_volume_size` | — | PowerStore | `bytes` | होस्ट को दिखने वाला हर वॉल्यूम का आकार, बाइट में। |
| `powerstore_volume_logical_used` | — | PowerStore | `bytes` | होस्ट द्वारा हर वॉल्यूम में लिखा गया डेटा बाइट में, डीडुप्लिकेशन और कम्प्रेशन से पहले। |
| `powerstore_metricvolume_avg_read_latency` | — | PowerStore | `µs` | हर वॉल्यूम की औसत रीड लेटेंसी माइक्रोसेकंड में। धीमा वॉल्यूम ढूँढ़ने के लिए volume_id के अनुसार समूहित करें, जिसमें वॉल्यूम का नाम होता है। |
| `powerstore_metricvolume_avg_write_latency` | — | PowerStore | `µs` | हर वॉल्यूम की औसत राइट लेटेंसी माइक्रोसेकंड में। |
| `powerstore_metricvolume_avg_read_iops` | — | PowerStore | `ops/s` | हर वॉल्यूम के प्रति सेकंड रीड ऑपरेशन। |
| `powerstore_metricvolume_avg_write_iops` | — | PowerStore | `ops/s` | हर वॉल्यूम के प्रति सेकंड राइट ऑपरेशन। |
| `powerstore_metricvolume_avg_read_bandwidth` | — | PowerStore | `bytes/s` | हर वॉल्यूम से प्रति सेकंड पढ़े गए बाइट। |
| `powerstore_metricvolume_avg_write_bandwidth` | — | PowerStore | `bytes/s` | हर वॉल्यूम में प्रति सेकंड लिखे गए बाइट। |
| `powerstore_volumegroup_logical_provisioned` | — | PowerStore | `bytes` | हर वॉल्यूम समूह के वॉल्यूम को प्रावधानित क्षमता, बाइट में। name के अनुसार समूहित करें। |
| `powerstore_volumegroup_logical_used` | — | PowerStore | `bytes` | होस्ट द्वारा हर वॉल्यूम समूह के वॉल्यूम में लिखा गया डेटा बाइट में, डीडुप्लिकेशन और कम्प्रेशन से पहले। |
| `powerstore_metricvg_avg_read_latency` | — | PowerStore | `µs` | हर वॉल्यूम समूह के वॉल्यूम पर औसत रीड लेटेंसी, माइक्रोसेकंड में। volume_group_id के अनुसार समूहित करें, जिसमें समूह का नाम होता है। |
| `powerstore_metricvg_avg_write_latency` | — | PowerStore | `µs` | हर वॉल्यूम समूह के वॉल्यूम पर औसत राइट लेटेंसी, माइक्रोसेकंड में। |
| `powerstore_metricvg_avg_total_iops` | — | PowerStore | `ops/s` | हर वॉल्यूम समूह के वॉल्यूम पर प्रति सेकंड रीड और राइट ऑपरेशन। |
| `netapp_svm_new_status` | — | ONTAP | — | जब तक SVM चल रहा है तब तक 1 — `svm` से समूहित करें |
| `netapp_svm_labels` | `state=stopped`, `type=data` | ONTAP | — | हर रुके हुए डेटा SVM के लिए एक सीरीज़ |
| `netapp_volume_size_used_percent` | — | ONTAP | `%` | हर वॉल्यूम की जगह का उपयोग में हिस्सा, जैसा `volume show` बताता है — `volume` और `svm` से समूहित करें |
| `netapp_volume_size_total` | — | ONTAP | `bytes` | हर वॉल्यूम का उपयोग योग्य आकार, उसके स्नैपशॉट रिज़र्व को छोड़कर |
| `netapp_volume_size_used` | — | ONTAP | `bytes` | हर वॉल्यूम की उपयोग में जगह |
| `netapp_volume_size_available` | — | ONTAP | `bytes` | हर वॉल्यूम में बची जगह |
| `netapp_volume_snapshots_size_used` | — | ONTAP | `bytes` | हर वॉल्यूम के स्नैपशॉट जितनी जगह लेते हैं |
| `netapp_volume_inode_used_percent` | — | ONTAP | `%` | हर वॉल्यूम की फ़ाइलों (inode) का उपयोग में हिस्सा |
| `netapp_volume_sis_total_saved_percent` | — | ONTAP | `%` | हर वॉल्यूम के डेटा का वह हिस्सा जो डीडुप्लिकेशन और कम्प्रेशन बचाते हैं |
| `netapp_volume_new_status` | — | ONTAP | — | जब तक वॉल्यूम ऑनलाइन है तब तक 1 |
| `netapp_volume_read_latency` | — | ONTAP | `µs` | हर वॉल्यूम पर औसत रीड लेटेंसी |
| `netapp_volume_write_latency` | — | ONTAP | `µs` | हर वॉल्यूम पर औसत राइट लेटेंसी |
| `netapp_volume_read_ops` | — | ONTAP | `ops/s` | हर वॉल्यूम पर प्रति सेकंड रीड ऑपरेशन |
| `netapp_volume_write_ops` | — | ONTAP | `ops/s` | हर वॉल्यूम पर प्रति सेकंड राइट ऑपरेशन |
| `netapp_volume_read_data` | — | ONTAP | `bytes/s` | हर वॉल्यूम से प्रति सेकंड पढ़े गए बाइट |
| `netapp_volume_write_data` | — | ONTAP | `bytes/s` | हर वॉल्यूम में प्रति सेकंड लिखे गए बाइट |
| `netapp_lun_size_used_percent` | — | ONTAP | `%` | हर LUN के आकार का वह हिस्सा जो उसके होस्ट ने लिखा है |
| `netapp_lun_size` | — | ONTAP | `bytes` | वह आकार जो हर LUN अपने होस्ट को दिखाता है |
| `netapp_lun_size_used` | — | ONTAP | `bytes` | हर LUN अपने वॉल्यूम में जितनी जगह उपयोग करता है |
| `netapp_lun_new_status` | — | ONTAP | — | जब तक LUN ऑनलाइन है तब तक 1 |
| `netapp_lun_avg_read_latency` | — | ONTAP | `µs` | हर LUN पर औसत रीड लेटेंसी |
| `netapp_lun_avg_write_latency` | — | ONTAP | `µs` | हर LUN पर औसत राइट लेटेंसी |
| `netapp_lun_read_ops` | — | ONTAP | `ops/s` | हर LUN पर प्रति सेकंड रीड ऑपरेशन |
| `netapp_lun_write_ops` | — | ONTAP | `ops/s` | हर LUN पर प्रति सेकंड राइट ऑपरेशन |
| `netapp_lun_read_data` | — | ONTAP | `bytes/s` | हर LUN से प्रति सेकंड पढ़े गए बाइट |
| `netapp_lun_write_data` | — | ONTAP | `bytes/s` | हर LUN में प्रति सेकंड लिखे गए बाइट |
| `powermax_storage_group_response_time_usec` | — | PowerMax | `µs` | हर स्टोरेज समूह के लिए एक I/O में लगने वाला औसत समय, माइक्रोसेकंड में, उसके storage_group लेबल के अनुसार, Unisphere के पिछले 5-मिनट अंतराल के दौरान |
| `powermax_storage_group_read_response_time_usec` | — | PowerMax | `µs` | हर स्टोरेज समूह के लिए एक रीड में लगने वाला औसत समय, माइक्रोसेकंड में, उसके storage_group लेबल के अनुसार |
| `powermax_storage_group_write_response_time_usec` | — | PowerMax | `µs` | हर स्टोरेज समूह के लिए एक राइट में लगने वाला औसत समय, माइक्रोसेकंड में, उसके storage_group लेबल के अनुसार |
| `powermax_storage_group_iops` | — | PowerMax | `ops/s` | हर स्टोरेज समूह के लिए प्रति सेकंड होस्ट I/O, उसके storage_group लेबल के अनुसार |
| `powermax_storage_group_throughput_bytes` | — | PowerMax | `bytes/s` | हर स्टोरेज समूह के लिए होस्ट प्रति सेकंड जितने बाइट पढ़ते और लिखते हैं, उसके storage_group लेबल के अनुसार |
| `powermax_storage_group_used_bytes` | — | PowerMax | `bytes` | हर स्टोरेज समूह के वॉल्यूम जितनी क्षमता उपयोग करते हैं, बाइट में, उसके storage_group लेबल के अनुसार |
| `powermax_storage_group_host_io_limit_exceeded_percent` | — | PowerMax | `%` | अंतराल का वह हिस्सा जिसमें हर स्टोरेज समूह अपनी होस्ट I/O सीमा से रुका रहा, प्रतिशत में। केवल सीमा सेट वाले स्टोरेज समूह इसे रिपोर्ट करते हैं |
| `powermax_storage_group_realtime_read_response_time_usec` | — | PowerMax | `µs` | Unisphere में रीयल-टाइम संग्रह के लिए पंजीकृत स्टोरेज समूहों का रीड प्रतिक्रिया समय, माइक्रोसेकंड में, हर 5 सेकंड में। हर ऐरे पर अधिकतम 100 स्टोरेज समूह पंजीकृत किए जा सकते हैं |
| `powermax_storage_group_realtime_write_response_time_usec` | — | PowerMax | `µs` | Unisphere में रीयल-टाइम संग्रह के लिए पंजीकृत स्टोरेज समूहों का राइट प्रतिक्रिया समय, माइक्रोसेकंड में, हर 5 सेकंड में |
| `powermax_storage_group_realtime_iops` | — | PowerMax | `ops/s` | रीयल-टाइम संग्रह के लिए पंजीकृत स्टोरेज समूहों के प्रति सेकंड होस्ट I/O, हर 5 सेकंड में |
| `powermax_storage_group_realtime_throughput_bytes` | — | PowerMax | `bytes/s` | रीयल-टाइम संग्रह के लिए पंजीकृत स्टोरेज समूहों के प्रति सेकंड बाइट, हर 5 सेकंड में |
| `powermax_volume_response_time_usec` | — | PowerMax | `µs` | हर वॉल्यूम के लिए एक I/O में लगने वाला औसत समय, माइक्रोसेकंड में, उसके volume लेबल के अनुसार। Unisphere इसे केवल रीयल-टाइम संग्रह के लिए पंजीकृत स्टोरेज समूहों के वॉल्यूम के लिए रिपोर्ट करता है |
| `powermax_volume_iops` | — | PowerMax | `ops/s` | हर वॉल्यूम के लिए प्रति सेकंड होस्ट I/O, उसके volume लेबल के अनुसार, रीयल-टाइम संग्रह के लिए पंजीकृत स्टोरेज समूहों के वॉल्यूम के लिए |
| `powermax_volume_used_bytes` | — | PowerMax | `bytes` | हर वॉल्यूम जितनी क्षमता उपयोग करता है, बाइट में, उसके volume लेबल के अनुसार |
| `hpewsapi_volume_read_latency_usec` | — | 3PAR / Primera / Alletra | `µs` | हर वर्चुअल वॉल्यूम के लिए औसत रीड सर्विस समय, माइक्रोसेकंड में, उसके `volume` लेबल के अनुसार |
| `hpewsapi_volume_write_latency_usec` | — | 3PAR / Primera / Alletra | `µs` | हर वर्चुअल वॉल्यूम के लिए औसत राइट सर्विस समय, माइक्रोसेकंड में, उसके `volume` लेबल के अनुसार |
| `hpewsapi_volume_read_iops` | — | 3PAR / Primera / Alletra | `ops/s` | हर वर्चुअल वॉल्यूम के लिए प्रति सेकंड रीड I/O, उसके `volume` लेबल के अनुसार |
| `hpewsapi_volume_write_iops` | — | 3PAR / Primera / Alletra | `ops/s` | हर वर्चुअल वॉल्यूम के लिए प्रति सेकंड राइट I/O, उसके `volume` लेबल के अनुसार |
| `hpewsapi_volume_read_throughput_bytes` | — | 3PAR / Primera / Alletra | `bytes/s` | हर वर्चुअल वॉल्यूम से प्रति सेकंड पढ़े गए बाइट, उसके `volume` लेबल के अनुसार |
| `hpewsapi_volume_write_throughput_bytes` | — | 3PAR / Primera / Alletra | `bytes/s` | हर वर्चुअल वॉल्यूम पर प्रति सेकंड लिखे गए बाइट, उसके `volume` लेबल के अनुसार |
| `hpewsapi_volume_used_bytes` | — | 3PAR / Primera / Alletra | `bytes` | हर वर्चुअल वॉल्यूम द्वारा उपयोगकर्ता, स्नैपशॉट और एडमिन स्थान में उपयोग किया गया स्थान, उसके `volume` लेबल के अनुसार |
| `hpenimble_volume_capacity_bytes` | — | Alletra 6000 / Nimble | `bytes` | हर वॉल्यूम का प्रोविज़न किया गया आकार, उसके `volume` लेबल के अनुसार |
| `hpenimble_volume_used_bytes` | — | Alletra 6000 / Nimble | `bytes` | हर वॉल्यूम और उसके स्नैपशॉट द्वारा उपयोग किया गया कम्प्रेस्ड भौतिक स्थान, उसके `volume` लेबल के अनुसार |
| `hpenimble_volume_snapshot_used_bytes` | — | Alletra 6000 / Nimble | `bytes` | हर वॉल्यूम के स्नैपशॉट द्वारा उपयोग किया गया कम्प्रेस्ड स्थान, उसके `volume` लेबल के अनुसार |
| `hpenimble_volume_data_reduction_ratio` | — | Alletra 6000 / Nimble | `ratio` | हर वॉल्यूम के लिए प्रभावी डेटा रिडक्शन अनुपात, उसके `volume` लेबल के अनुसार |
| `hpenimble_volume_read_latency_usec` | — | Alletra 6000 / Nimble | `µs` | हर वॉल्यूम के लिए 5 मिनट की औसत रीड लेटेंसी, माइक्रोसेकंड में, उसके `volume` लेबल के अनुसार |
| `hpenimble_volume_write_latency_usec` | — | Alletra 6000 / Nimble | `µs` | हर वॉल्यूम के लिए 5 मिनट की औसत राइट लेटेंसी, माइक्रोसेकंड में, उसके `volume` लेबल के अनुसार |
| `hpenimble_volume_read_iops` | — | Alletra 6000 / Nimble | `ops/s` | हर वॉल्यूम के लिए 5 मिनट के औसत रीड IOPS, उसके `volume` लेबल के अनुसार |
| `hpenimble_volume_write_iops` | — | Alletra 6000 / Nimble | `ops/s` | हर वॉल्यूम के लिए 5 मिनट के औसत राइट IOPS, उसके `volume` लेबल के अनुसार |
| `hpenimble_volume_read_throughput_bytes` | — | Alletra 6000 / Nimble | `bytes/s` | हर वॉल्यूम के लिए 5 मिनट की औसत रीड बैंडविड्थ, बाइट प्रति सेकंड में, उसके `volume` लेबल के अनुसार |
| `hpenimble_volume_write_throughput_bytes` | — | Alletra 6000 / Nimble | `bytes/s` | हर वॉल्यूम के लिए 5 मिनट की औसत राइट बैंडविड्थ, बाइट प्रति सेकंड में, उसके `volume` लेबल के अनुसार |

### होस्ट

| मेट्रिक | फ़िल्टर | प्लेटफ़ॉर्म | इकाई | विवरण |
| --- | --- | --- | --- | --- |
| `purefa_host_connectivity_info` | — | FlashArray | `count` | हर होस्ट के लिए एक सीरीज़ (मान 1), कनेक्टिविटी लेबल `status` (`healthy`, `critical`, `unused`) और `details` (`Redundant`, `Single Controller`, `None`, ...) के साथ |
| `purefa_host_performance_latency_usec` | `dimension=usec_per_read_op` | FlashArray | `µs` | हर होस्ट को दिखने वाली औसत रीड लेटेंसी — `host` से समूहित करें |
| `purefa_host_performance_latency_usec` | `dimension=usec_per_write_op` | FlashArray | `µs` | हर होस्ट को दिखने वाली औसत राइट लेटेंसी |
| `purefa_host_performance_throughput_iops` | `dimension=reads_per_sec` | FlashArray | `ops/s` | हर होस्ट के प्रति सेकंड रीड ऑपरेशन |
| `purefa_host_performance_throughput_iops` | `dimension=writes_per_sec` | FlashArray | `ops/s` | हर होस्ट के प्रति सेकंड राइट ऑपरेशन |
| `hpewsapi_host_active_paths` | — | 3PAR / Primera / Alletra | `count` | हर होस्ट के लिए लॉग इन किए गए सक्रिय Fibre Channel और iSCSI इनिशिएटर पाथ की संख्या, उसके `host` लेबल के अनुसार |
| `hpenimble_host_initiators` | — | Alletra 6000 / Nimble | `count` | हर इनिशिएटर समूह में पंजीकृत Fibre Channel या iSCSI इनिशिएटर की संख्या, उसके `host` लेबल के अनुसार |

### रेप्लिकेशन

| मेट्रिक | फ़िल्टर | प्लेटफ़ॉर्म | इकाई | विवरण |
| --- | --- | --- | --- | --- |
| `purefa_pod_replica_links_lag_max_msec` | — | FlashArray | `ms` | हर पॉड रेप्लिका लिंक (ActiveDR / एसिंक्रोनस) का सबसे बड़ा रेप्लिकेशन लैग, लेबल `local_pod`, `remote_pod`, `remote`, `direction` और `status` के साथ — `local_pod` से समूहित करें |
| `purefa_pod_replica_links_lag_average_msec` | — | FlashArray | `ms` | हर पॉड रेप्लिका लिंक का औसत रेप्लिकेशन लैग |
| `purefa_pod_performance_replication_bandwidth_bytes` | `direction=total` | FlashArray | `bytes/s` | हर पॉड का रेप्लिकेशन ट्रैफ़िक, लेबल `direction` और `dimension` के साथ |
| `purefa_pod_performance_latency_usec` | `dimension=usec_per_mirrored_write_op` | FlashArray | `µs` | हर ActiveCluster पॉड की औसत मिरर्ड राइट लेटेंसी |
| `powerstore_metro_witness_status` | — | PowerStore | `count` | हर Metro Witness की स्थिति: 0 OK, 1 आंशिक रूप से कनेक्टेड, 2 डिस्कनेक्टेड, 3 हटाया जा रहा, 4 इनिशियलाइज़ हो रहा। 0 से ऊपर होने पर Metro सेशन शायद अपने आप फ़ेलओवर न करे। |
| `netapp_snapmirror_lag_time` | — | ONTAP | `s` | हर SnapMirror संबंध का गंतव्य अपने स्रोत से कितना पीछे है |
| `netapp_snapmirror_schedule_seconds` | — | ONTAP | `s` | हर संबंध का शेड्यूल कितनी-कितनी देर में ट्रांसफ़र करता है; एजेंट इसे शेड्यूल के नाम से लिखता है |
| `netapp_snapmirror_last_transfer_duration` | — | ONTAP | `s` | हर संबंध के आख़िरी ट्रांसफ़र में कितना समय लगा |
| `netapp_snapmirror_last_transfer_size` | — | ONTAP | `bytes` | हर संबंध के आख़िरी ट्रांसफ़र ने कितना भेजा |
| `netapp_snapmirror_update_failed_count` | — | ONTAP | `count` | हर संबंध के कितने अपडेट विफल हुए हैं; यह सिर्फ़ बढ़ता है |
| `netapp_snapmirror_labels` | `healthy=false` | ONTAP | — | हर उस संबंध के लिए एक सीरीज़ जिसे ONTAP अस्वस्थ बताता है, कारण `unhealthy_reason` में |
| `powermax_srdf_group_not_healthy` | — | PowerMax | `count` | हर उस SRDF समूह के लिए एक सीरीज़ जिसका लिंक ऑफ़लाइन है या जिसके पेयर सस्पेंड, पार्टिशन, स्प्लिट, फ़ेलओवर या अमान्य हैं (मान 1), उसके srdf_group, state और remote_symmetrix_id लेबल के साथ। जब तक समूह रेप्लिकेट करता है, यह सीरीज़ नहीं होती |
| `powermax_srdf_group_lag_seconds` | — | PowerMax | `s` | हर एसिंक्रोनस SRDF समूह की रिमोट कॉपी कितनी पीछे है, सेकंड में, उसके srdf_group लेबल के अनुसार। अभी फ़ेलओवर होने पर उतने समय के राइट खो जाएँगे |
| `powermax_srdf_group_throughput_bytes` | — | PowerMax | `bytes/s` | हर SRDF समूह अपने रिमोट ऐरे को प्रति सेकंड जितने बाइट भेजता है, उसके srdf_group लेबल के अनुसार |
| `powermax_srdf_group_response_time_usec` | — | PowerMax | `µs` | हर SRDF समूह के लिए एक रेप्लिकेट किए गए राइट को रिमोट ऐरे तक पहुँचने में लगने वाला औसत समय, माइक्रोसेकंड में, उसके srdf_group लेबल के अनुसार |
| `hpewsapi_rcg_not_healthy` | — | 3PAR / Primera / Alletra | `count` | हर उस Remote Copy समूह के लिए एक सीरीज़ जिसकी स्थिति रुकी हुई, failsafe या लॉगिंग है, या जिसकी सिंक स्थिति असिंक या पुरानी है (मान 1), उसके `rcg` लेबल के अनुसार |
| `hpenimble_partner_unhealthy` | — | Alletra 6000 / Nimble | `count` | हर उस रेप्लिकेशन पार्टनर के लिए एक सीरीज़ जो पहुँच से बाहर है, रुका हुआ है या सिंक त्रुटि रिपोर्ट कर रहा है (मान 1), उसके `partner` लेबल के अनुसार |

### हार्डवेयर

| मेट्रिक | फ़िल्टर | प्लेटफ़ॉर्म | इकाई | विवरण |
| --- | --- | --- | --- | --- |
| `purefa_hw_component_status` | — | FlashArray | `count` | हर हार्डवेयर कंपोनेंट के लिए एक सीरीज़ (मान 1) — चेसिस, कंट्रोलर, ड्राइव और NVRAM बे, पावर सप्लाई, पंखे, तापमान सेंसर, Ethernet और Fibre Channel पोर्ट — लेबल `component_status` (`ok`, `critical`, `degraded`, `device_off`, `identifying`, `not_installed`, `unknown`) के साथ |
| `purefa_hw_component_temperature_celsius` | — | FlashArray | `°C` | हर सेंसर का तापमान — `component_name` से समूहित करें |
| `purefa_drive_capacity_bytes` | — | FlashArray | `bytes` | हर ड्राइव की कच्ची क्षमता, उसके `component_status` (`healthy`, `failed`, `missing`, `recovering`, `unhealthy`, `empty`, ...) और प्रकार के लेबल के साथ |
| `purefa_network_interface_performance_errors` | `dimension=total_errors_per_sec` | FlashArray | `errors/s` | हर Ethernet और Fibre Channel इंटरफ़ेस पर प्रति सेकंड त्रुटियाँ — लगातार त्रुटियों का मतलब आमतौर पर खराब केबल, ऑप्टिक या स्विच पोर्ट है |
| `purefb_hardware_health` | — | FlashBlade | — | हर हार्डवेयर कंपोनेंट (ब्लेड, फ़ैब्रिक मॉड्यूल, पावर सप्लाई, पंखे, ...) का स्वास्थ्य: 1 = स्वस्थ, 2 = अप्रयुक्त, 0 = अस्वस्थ। `name` के अनुसार न्यूनतम लें |
| `powerstore_hardware_node_state` | — | PowerStore | `count` | जब तक किसी अप्लायंस का नोड Healthy है तब तक 1, किसी भी दूसरी स्थिति में 0, जिसका नाम उसका state लेबल बताता है (Failed, Disconnected, Initializing...)। name और appliance_id के अनुसार समूहित करें। |
| `powerstore_hardware_drive_state` | — | PowerStore | `count` | जब तक ड्राइव Healthy है तब तक 1, जब वह खराब हो गई हो, निकाल दी गई हो या तैयार न हो तब 0। हर ड्राइव के लिए एक घटना शुरू करने के लिए name के अनुसार समूहित करें। |
| `powerstore_wear_metrics_by_drive` | — | PowerStore | `%` | हर ड्राइव के राइट एंड्योरेंस का बचा हिस्सा, प्रतिशत में। 0 के पास की ड्राइव अपने जीवनकाल के अंत के करीब है: उसे बदलने की योजना बनाएँ। |
| `powerstore_hardware_fan_state` | — | PowerStore | `count` | जब तक नोड का फ़ैन मॉड्यूल Healthy है तब तक 1, जब वह खराब हो गया हो या निकाल दिया गया हो तब 0। |
| `powerstore_hardware_power_supply_state` | — | PowerStore | `count` | जब तक नोड की पावर सप्लाई Healthy है तब तक 1, जब वह खराब हो गई हो, इनपुट पावर खो चुकी हो या डिस्कनेक्ट हो गई हो तब 0। |
| `powerstore_hardware_battery_state` | — | PowerStore | `count` | जब तक नोड का बैटरी बैकअप मॉड्यूल Healthy है तब तक 1, जब उसमें खराबी आ गई हो या वह डिस्कनेक्ट हो गया हो तब 0। |
| `powerstore_fc_port_is_link_up` | — | PowerStore | `count` | जब तक Fibre Channel पोर्ट का लिंक अप है तब तक 1, जब तक वह डाउन है तब तक 0; जिस पोर्ट में कोई केबल नहीं लगी, वह हमेशा डाउन रहता है। fc_port_id के अनुसार समूहित करें, जिसमें पोर्ट का नाम होता है। |
| `powerstore_eth_port_is_link_up` | — | PowerStore | `count` | जब तक Ethernet पोर्ट का लिंक अप है तब तक 1, जब तक वह डाउन है तब तक 0। eth_port_id के अनुसार समूहित करें, जिसमें पोर्ट का नाम होता है। |
| `powerstore_metricfcport_avg_read_latency` | — | PowerStore | `µs` | हर Fibre Channel पोर्ट से होकर रीड की औसत लेटेंसी, माइक्रोसेकंड में। |
| `powerstore_metricfcport_avg_write_latency` | — | PowerStore | `µs` | हर Fibre Channel पोर्ट से होकर राइट की औसत लेटेंसी, माइक्रोसेकंड में। |
| `powerstore_metricfcport_avg_total_iops` | — | PowerStore | `ops/s` | हर Fibre Channel पोर्ट से होकर प्रति सेकंड रीड और राइट ऑपरेशन। |
| `powerstore_metricfcport_avg_total_bandwidth` | — | PowerStore | `bytes/s` | हर Fibre Channel पोर्ट से होकर प्रति सेकंड पढ़े और लिखे गए बाइट। |
| `powerstore_metricfcport_avg_invalid_crc_count_ps` | — | PowerStore | `errors/s` | हर Fibre Channel पोर्ट पर प्रति सेकंड प्राप्त अमान्य CRC वाले फ़्रेम। लगातार त्रुटियों का मतलब आमतौर पर खराब केबल, ऑप्टिक या स्विच पोर्ट होता है। |
| `powerstore_metricfcport_avg_link_failure_count_ps` | — | PowerStore | `errors/s` | हर Fibre Channel पोर्ट पर प्रति सेकंड लिंक विफलताएँ। कोई भी हो तो पोर्ट की केबल, ऑप्टिक और स्विच देखना उचित है। |
| `powerstore_metricethport_avg_bytes_rx_ps` | — | PowerStore | `bytes/s` | हर Ethernet पोर्ट पर प्रति सेकंड प्राप्त बाइट। |
| `powerstore_metricethport_avg_bytes_tx_ps` | — | PowerStore | `bytes/s` | हर Ethernet पोर्ट पर प्रति सेकंड भेजे गए बाइट। |
| `powerstore_metricethport_avg_pkt_rx_crc_error_ps` | — | PowerStore | `errors/s` | हर Ethernet पोर्ट पर प्रति सेकंड CRC त्रुटि के साथ प्राप्त पैकेट। लगातार त्रुटियों का मतलब आमतौर पर खराब केबल, ऑप्टिक या स्विच पोर्ट होता है। |
| `netapp_node_new_status` | — | ONTAP | — | जब तक ONTAP नोड को स्वस्थ बताता है तब तक 1 — `node` से समूहित करें |
| `netapp_node_avg_processor_busy` | — | ONTAP | `%` | हर नोड के प्रोसेसर कितने व्यस्त हैं |
| `netapp_node_failed_fan` | — | ONTAP | `count` | हर नोड के ख़राब पंखे |
| `netapp_node_failed_power` | — | ONTAP | `count` | हर नोड की ख़राब पावर सप्लाई |
| `netapp_node_uptime` | — | ONTAP | `s` | हर नोड कितनी देर से चल रहा है; गिरावट का मतलब रीबूट या गिवबैक है |
| `netapp_disk_new_status` | — | ONTAP | — | जब तक डिस्क कोई आउटेज नहीं बताती तब तक 1 — `disk` से समूहित करें |
| `netapp_health_disk_alerts` | — | ONTAP | `count` | हर उस डिस्क के लिए एक सीरीज़ जिसे ONTAP ख़राब या अनअसाइन्ड बताता है, जब तक ऐसा है |
| `netapp_shelf_new_status` | — | ONTAP | — | जब तक डिस्क शेल्फ़ ऑनलाइन है तब तक 1 |
| `netapp_health_shelf_alerts` | — | ONTAP | `count` | किसी डिस्क शेल्फ़ पर ONTAP की बताई हर ख़राबी के लिए एक सीरीज़, जब तक वह बनी रहती है |
| `netapp_shelf_psu_status` | — | ONTAP | — | जब तक शेल्फ़ की पावर सप्लाई सामान्य है तब तक 1 |
| `netapp_shelf_fan_status` | — | ONTAP | — | जब तक शेल्फ़ का पंखा सामान्य है तब तक 1 |
| `netapp_shelf_temperature_status` | — | ONTAP | — | जब तक शेल्फ़ का तापमान सेंसर अपनी सीमाओं के भीतर है तब तक 1 |
| `netapp_shelf_temperature_reading` | — | ONTAP | `°C` | हर शेल्फ़ तापमान सेंसर की रीडिंग |
| `netapp_environment_sensor_status` | — | ONTAP | — | जब तक नोड का एनवायरनमेंट सेंसर अपनी सीमाओं के भीतर है तब तक 1 |
| `netapp_health_node_alerts` | — | ONTAP | `count` | हर उस नोड के लिए एक सीरीज़ जिसे ONTAP अस्वस्थ बताता है, जब तक ऐसा है |
| `netapp_health_ha_alerts` | — | ONTAP | `count` | हर उस नोड के लिए एक सीरीज़ जो अपने HA पार्टनर का काम नहीं संभाल सकता, जब तक नहीं संभाल सकता |
| `netapp_net_port_status` | — | ONTAP | — | जब तक Ethernet पोर्ट का लिंक चालू है तब तक 1 |
| `netapp_health_network_ethernet_port_alerts` | — | ONTAP | `count` | हर उस सक्षम Ethernet पोर्ट के लिए एक सीरीज़ जो बंद है, जब तक ऐसा है |
| `netapp_nic_rx_bytes` | — | ONTAP | `bytes/s` | हर Ethernet पोर्ट प्रति सेकंड जितने बाइट प्राप्त करता है |
| `netapp_nic_tx_bytes` | — | ONTAP | `bytes/s` | हर Ethernet पोर्ट प्रति सेकंड जितने बाइट भेजता है |
| `netapp_nic_util_percent` | — | ONTAP | `%` | हर Ethernet पोर्ट की गति का कितना हिस्सा उपयोग में है |
| `netapp_nic_rx_total_errors` | — | ONTAP | `count` | हर Ethernet पोर्ट ने पिछले एक मिनट में जितनी प्राप्ति त्रुटियाँ गिनीं |
| `netapp_fcp_read_data` | — | ONTAP | `bytes/s` | हर Fibre Channel पोर्ट से प्रति सेकंड पढ़े गए बाइट |
| `netapp_fcp_write_data` | — | ONTAP | `bytes/s` | हर Fibre Channel पोर्ट से प्रति सेकंड लिखे गए बाइट |
| `netapp_fcp_util_percent` | — | ONTAP | `%` | हर Fibre Channel पोर्ट की गति का कितना हिस्सा उपयोग में है |
| `netapp_fcp_link_failure` | — | ONTAP | `count` | हर Fibre Channel पोर्ट ने पिछले एक मिनट में जितनी लिंक विफलताएँ गिनीं |
| `powermax_director_offline` | — | PowerMax | `count` | हर उस डायरेक्टर के लिए एक सीरीज़ जो ऑनलाइन नहीं है (मान 1), उसके director, role और status लेबल के साथ। जब तक हर डायरेक्टर ऑनलाइन है, यह सीरीज़ नहीं होती |
| `powermax_director_busy_percent` | — | PowerMax | `%` | हर डायरेक्टर कितना व्यस्त है, प्रतिशत में, उसके component लेबल के अनुसार (जैसे FA-1D) |
| `powermax_port_offline` | — | PowerMax | `count` | हर उस पोर्ट के लिए एक सीरीज़ जो होस्ट या SRDF को सेवा देता है (किसी port group, masking view या SRDF समूह में) लेकिन चालू नहीं है (मान 1), उसके component, protocol और status लेबल के साथ। जिन पोर्ट का कोई उपयोग नहीं करता, वे छोड़ दिए जाते हैं: हो सकता है वे जान-बूझकर बंद हों |
| `powermax_port_busy_percent` | — | PowerMax | `%` | हर पोर्ट कितना व्यस्त है, प्रतिशत में, उसके component लेबल के अनुसार (जैसे FA-1D:4) |
| `powermax_port_read_throughput_bytes` | — | PowerMax | `bytes/s` | हर पोर्ट से प्रति सेकंड पढ़े गए बाइट, उसके component लेबल के अनुसार |
| `powermax_port_rx_power_milliwatts` | — | PowerMax | `mW` | हर ऑप्टिकल पोर्ट को मिलने वाली रोशनी की पावर, मिलीवाट में, उसके component लेबल के अनुसार। घटता मान किसी ऑप्टिक या केबल के खराब होने का संकेत है। Unisphere 10.3 या बाद का संस्करण चाहिए |
| `powerscale_node_health` | — | PowerScale | — | हर नोड जो स्वास्थ्य बताता है: 0 का अर्थ OK, 1 का अर्थ ध्यान देने की ज़रूरत, 2 का अर्थ डाउन और 3 का अर्थ अमान्य — `node` से समूहित करें |
| `powerscale_node_read_only` | — | PowerScale | — | जब तक नोड केवल-पढ़ने वाले मोड में है तब तक 1, अन्यथा 0 — `node` से समूहित करें |
| `powerscale_node_cpu_busy_percent` | — | PowerScale | `%` | हर नोड के इस्तेमाल हो रहे CPU समय का हिस्सा — `node` से समूहित करें |
| `powerscale_node_ifs_read_bytes_per_second` | — | PowerScale | `bytes/s` | हर नोड के ज़रिए `/ifs` से प्रति सेकंड पढ़े गए बाइट |
| `powerscale_node_ifs_write_bytes_per_second` | — | PowerScale | `bytes/s` | हर नोड के ज़रिए `/ifs` में प्रति सेकंड लिखे गए बाइट |
| `powerscale_drive_size_bytes` | — | PowerScale | `bytes` | हर ड्राइव बे के लिए एक सीरीज़, ड्राइव के आकार के मान वाली, और उसके `status` (`HEALTHY`, `SMARTFAIL`, `DEAD`, ...), `model` और `serial` लेबल के साथ |
| `powerscale_drive_operations_per_second` | — | PowerScale | `ops/s` | हर ड्राइव प्रति सेकंड जितने ऑपरेशन सर्व करता है — `drive` से समूहित करें |
| `powerscale_temperature_celsius` | — | PowerScale | `°C` | हर नोड पर हर तापमान सेंसर की रीडिंग; प्रति नोड अधिकतम उसका सबसे गर्म सेंसर है |
| `powerscale_fan_speed_rpm` | — | PowerScale | `rpm` | हर नोड पर हर पंखे की गति; न्यूनतम मान धीमे पड़ते पंखे को ढूँढता है |
| `powerscale_interface_status` | — | PowerScale | — | हर नोड पोर्ट की स्थिति: 1 का अर्थ है चालू, 2 का अर्थ है बंद, 7 का अर्थ है पोर्ट के नीचे की परत बंद (कोई लिंक नहीं); जो पोर्ट चालू होना चाहिए उसके लिए `admin_status` 1 होता है |
| `hpewsapi_node_offline` | — | 3PAR / Primera / Alletra | `count` | हर उस कंट्रोलर नोड के लिए एक सीरीज़ जो ऑफ़लाइन, ख़राब या विफल है (मान 1), उसके `component` लेबल के अनुसार |
| `hpewsapi_node_cpu_busy_percent` | — | 3PAR / Primera / Alletra | `%` | हर कंट्रोलर नोड के लिए CPU व्यस्तता उपयोग, प्रतिशत में, उसके `component` लेबल के अनुसार |
| `hpewsapi_disk_unhealthy` | — | 3PAR / Primera / Alletra | `count` | हर उस भौतिक ड्राइव के लिए एक सीरीज़ जिसकी स्थिति ख़राब या विफल है (मान 1), उसके `component` लेबल के अनुसार |
| `hpewsapi_disk_temperature_celsius` | — | 3PAR / Primera / Alletra | `°C` | हर भौतिक ड्राइव के लिए रिपोर्ट किया गया तापमान, डिग्री सेल्सियस में, उसके `component` लेबल के अनुसार |
| `hpewsapi_port_offline` | — | 3PAR / Primera / Alletra | `count` | हर उस कॉन्फ़िगर किए गए होस्ट, डिस्क या Remote Copy पोर्ट के लिए एक सीरीज़ जिसकी लिंक स्थिति तैयार नहीं है (मान 1), उसके `component` लेबल के अनुसार (खाली पोर्ट को अनदेखा किया जाता है) |
| `hpewsapi_port_busy_percent` | — | 3PAR / Primera / Alletra | `%` | हर कंट्रोलर पोर्ट के लिए व्यस्तता उपयोग, प्रतिशत में, उसके `component` लेबल के अनुसार |
| `hpewsapi_port_iops` | — | 3PAR / Primera / Alletra | `ops/s` | हर कंट्रोलर पोर्ट के माध्यम से प्रति सेकंड कुल I/O ऑपरेशन, उसके `component` लेबल के अनुसार |
| `hpewsapi_port_read_throughput_bytes` | — | 3PAR / Primera / Alletra | `bytes/s` | हर कंट्रोलर पोर्ट के माध्यम से प्रति सेकंड पढ़े गए बाइट, उसके `component` लेबल के अनुसार |
| `hpewsapi_port_write_throughput_bytes` | — | 3PAR / Primera / Alletra | `bytes/s` | हर कंट्रोलर पोर्ट के माध्यम से प्रति सेकंड लिखे गए बाइट, उसके `component` लेबल के अनुसार |
| `hpenimble_controller_unhealthy` | — | Alletra 6000 / Nimble | `count` | हर उस कंट्रोलर के लिए एक सीरीज़ जिसकी स्थिति, पावर, पंखा, थर्मल या NVDIMM बैटरी की स्थिति ख़राब या विफल है (मान 1), उसके `component` लेबल के अनुसार |
| `hpenimble_controller_temperature_celsius` | — | Alletra 6000 / Nimble | `°C` | हर कंट्रोलर पर सबसे अधिक तापमान सेंसर रीडिंग, डिग्री सेल्सियस में, उसके `component` लेबल के अनुसार |
| `hpenimble_disk_unhealthy` | — | Alletra 6000 / Nimble | `count` | हर उस भौतिक SSD या HDD के लिए एक सीरीज़ जिसकी स्थिति या RAID स्थिति विफल, दोषपूर्ण या ख़राब है (मान 1), उसके `component` लेबल के अनुसार |
| `hpenimble_disk_temperature_celsius` | — | Alletra 6000 / Nimble | `°C` | हर भौतिक ड्राइव के लिए रिपोर्ट किया गया तापमान, डिग्री सेल्सियस में, उसके `component` लेबल के अनुसार |
| `hpenimble_shelf_unhealthy` | — | Alletra 6000 / Nimble | `count` | हर उस ड्राइव शेल्फ़ के लिए एक सीरीज़ जिसका एनक्लोज़र, पावर, पंखा या तापमान स्थिति ख़राब या विफल है (मान 1), उसके `component` लेबल के अनुसार |
| `hpenimble_port_offline` | — | Alletra 6000 / Nimble | `count` | हर उस कॉन्फ़िगर किए गए Ethernet इंटरफ़ेस या Fibre Channel पोर्ट के लिए एक सीरीज़ जिसका लिंक डाउन है (मान 1), उसके `component` लेबल के अनुसार (अनकॉन्फ़िगर किए गए पोर्ट अनदेखे) |

### फ़ाइल सिस्टम

| मेट्रिक | फ़िल्टर | प्लेटफ़ॉर्म | इकाई | विवरण |
| --- | --- | --- | --- | --- |
| `purefb_file_systems_performance_latency_usec` | `dimension=usec_per_read_op` | FlashBlade | `µs` | हर फ़ाइल सिस्टम की औसत रीड लेटेंसी — `name` से समूहित करें |
| `purefb_file_systems_performance_latency_usec` | `dimension=usec_per_write_op` | FlashBlade | `µs` | हर फ़ाइल सिस्टम की औसत राइट लेटेंसी |
| `purefb_file_systems_space_bytes` | `space=total_physical` | FlashBlade | `bytes` | हर फ़ाइल सिस्टम की उपयोग की गई भौतिक जगह |
| `purefb_file_systems_space_bytes` | `space=available_ratio` | FlashBlade | `ratio` | हर फ़ाइल सिस्टम के प्रोविज़न किए गए आकार का अभी भी खाली हिस्सा, 0 से 1 — 0 के पास वह अपना कोटा भरने वाला है |
| `powerstore_nas_server_operational_status` | — | PowerStore | `count` | जब तक NAS सर्वर Started है तब तक 1, जब तक वह Stopped, Starting, Stopping, फ़ेलओवर हो चुका या Degraded (अपने बैकअप नोड के बिना चल रहा) है तब तक 0। name के अनुसार समूहित करें। |
| `powerstore_metricnas_avg_read_latency` | — | PowerStore | `µs` | हर NAS सर्वर द्वारा दिए गए रीड की औसत लेटेंसी, माइक्रोसेकंड में। nas_id के अनुसार समूहित करें, जिसमें सर्वर का नाम होता है। |
| `powerstore_metricnas_avg_write_latency` | — | PowerStore | `µs` | हर NAS सर्वर द्वारा दिए गए राइट की औसत लेटेंसी, माइक्रोसेकंड में। |
| `powerstore_metricnas_avg_total_iops` | — | PowerStore | `ops/s` | हर NAS सर्वर द्वारा दिए गए प्रति सेकंड रीड और राइट ऑपरेशन। |
| `powerstore_filesystem_logical_used_percent` | — | PowerStore | `%` | हर फ़ाइल सिस्टम के आकार का उपयोग में हिस्सा, प्रतिशत में: उसका लॉजिकल उपयोग भाग उसका प्रावधानित आकार। name के अनुसार समूहित करें। |
| `powerstore_filesystem_logical_provisioned` | — | PowerStore | `bytes` | क्लाइंट को दिखने वाला हर फ़ाइल सिस्टम का आकार, बाइट में। |
| `powerstore_filesystem_logical_used` | — | PowerStore | `bytes` | क्लाइंट द्वारा हर फ़ाइल सिस्टम में लिखा गया डेटा, बाइट में। |
| `powerstore_metricfilesystem_avg_read_latency` | — | PowerStore | `µs` | हर फ़ाइल सिस्टम से रीड की औसत लेटेंसी, माइक्रोसेकंड में। name के अनुसार समूहित करें। |
| `powerstore_metricfilesystem_avg_write_latency` | — | PowerStore | `µs` | हर फ़ाइल सिस्टम पर राइट की औसत लेटेंसी, माइक्रोसेकंड में। |
| `powerstore_metricfilesystem_avg_read_iops` | — | PowerStore | `ops/s` | हर फ़ाइल सिस्टम के प्रति सेकंड रीड ऑपरेशन। |
| `powerstore_metricfilesystem_avg_write_iops` | — | PowerStore | `ops/s` | हर फ़ाइल सिस्टम के प्रति सेकंड राइट ऑपरेशन। |

### बकेट

| मेट्रिक | फ़िल्टर | प्लेटफ़ॉर्म | इकाई | विवरण |
| --- | --- | --- | --- | --- |
| `purefb_buckets_performance_latency_usec` | `dimension=usec_per_read_op` | FlashBlade | `µs` | हर बकेट की औसत रीड लेटेंसी — `name` से समूहित करें |
| `purefb_buckets_space_bytes` | `space=total_physical` | FlashBlade | `bytes` | हर बकेट की उपयोग की गई भौतिक जगह |
| `purefb_buckets_object_count` | — | FlashBlade | `count` | हर बकेट में ऑब्जेक्ट की संख्या |

## निगरानी मानदंड

मानदंड मॉनिटर की किसी क्वेरी या सूत्र की तुलना एक थ्रेशोल्ड से करता है। स्टोरेज ऐरे मॉनिटर के मानदंड में कोई **फ़िल्टर प्रकार** नहीं होता: हर नियम इन फ़ील्ड के साथ मेट्रिक मान जाँचता है।

| फ़ील्ड | यह क्या करता है |
| --- | --- |
| **मेट्रिक** | जाँचने वाली क्वेरी या सूत्र, उसके वेरिएबल नाम से। |
| **एकत्रीकरण** | विंडो के मान एक उत्तर कैसे बनते हैं: **औसत**, **योग**, **अधिकतम मान**, **न्यूनतम मान**, **सभी मान** (पूरी विंडो में हर मान को मेल खाना चाहिए) या **कोई भी मान** (एक काफ़ी है)। |
| **शर्त** | **से बड़ा**, **से छोटा**, **से बड़ा या बराबर**, **से छोटा या बराबर**, **बराबर है** या **बराबर नहीं है** — या कोई विसंगति शर्त: **असामान्य रूप से अधिक**, **असामान्य रूप से कम** या **असामान्य**। **कोई डेटा नहीं** तब मेल खाता है जब क्वेरी ने विंडो में कुछ नहीं भेजा, और **डेटा है** तब जब उसने कुछ भेजा। **ऊपर जाने का अनुमान** और **नीचे जाने का अनुमान** तब मेल खाती हैं जब विंडो में मेट्रिक का रुझान **अनुमान अवधि** के अंत तक सीमा के पार हो। |
| **सीमा** | तुलना के लिए मान। मेट्रिक की इकाई होने पर उसके बगल में इकाई सूची होती है। विसंगति शर्तों के लिए नहीं दिखता। |
| **संवेदनशीलता** | केवल विसंगति शर्तें। **निम्न** (4σ), **मध्यम** (3σ, डिफ़ॉल्ट) या **उच्च** (2σ)। |
| **बेसलाइन विंडो** | केवल विसंगति शर्तें। 14 दिन (डिफ़ॉल्ट), 28, 60 या 90 दिन का इतिहास। |
| **यदि कोई डेटा नहीं** | **और फ़ील्ड** के अंतर्गत। जब विंडो में कोई सैंपल न हो तो क्या होता है: **Ignore** (डिफ़ॉल्ट), **Treat As Zero** या **ट्रिगर**। |

विसंगति शर्तें हर मान की तुलना बेसलाइन में सप्ताह के उसी घंटे से करती हैं। जब तक बेसलाइन विंडो में पर्याप्त इतिहास न हो, वे "Learning" स्थिति में रहती हैं, और कुछ नहीं उठातीं। यह मॉनिटर अपनी क्वेरी को एट्रिब्यूट से फ़िल्टर करता है, इसलिए हर क्वेरी, और समूहित क्वेरी की हर सीरीज़, की तुलना उसके अपने इतिहास से होती है, उतना पीछे तक जितने समय तक आपके मेट्रिक रखे जाते हैं। अगर वह दो सप्ताह से कम है, तो योग, गिनती या हिस्टोग्राम पर क्वेरी हमेशा उसी स्थिति में रहती है, और बाकी सब की तुलना मेट्रिक की हर सीरीज़ से होती है। हिस्टोग्राम का परसेंटाइल हमेशा उसी स्थिति में रहता है।

शुरुआत के लिए कुछ मानदंड:

- **कोई वॉल्यूम धीमा है:** `purefa_volume_performance_latency_usec` को `dimension=usec_per_read_op` पर फ़िल्टर, औसत, `name` से समूहित, **से बड़ा** `2000`, पिछले 10 मिनट में।
- **ऐरे भर रहा है:** `purefa_array_space_utilization`, अधिकतम, **से बड़ा** `85`, पिछले 15 मिनट में।
- **कोई होस्ट एक कंट्रोलर पर चल रहा है:** `purefa_host_connectivity_info` को `status=critical` पर फ़िल्टर, अधिकतम, `host` से समूहित, **से बड़ा** `0`।
- **कोई FlashBlade फ़ाइल सिस्टम लगभग भरा है:** `purefb_file_systems_space_bytes` को `space=available_ratio` पर फ़िल्टर, न्यूनतम, `name` से समूहित, **से छोटा** `0.05`।

### डिफ़ॉल्ट मानदंड

जो मॉनिटर आप टेम्पलेट से नहीं बनाते, वह दो मानदंडों से शुरू होता है:

| क्रम | मानदंड | कब मेल खाता है | फिर |
| --- | --- | --- | --- |
| 1 | जाँचें कि _मॉनिटर का नाम_ ऑफ़लाइन है या नहीं | पहली क्वेरी में पूरी विंडो में कोई डेटा नहीं है | मॉनिटर को **ऑफ़लाइन** चिह्नित करता है और घटना "_मॉनिटर का नाम_ ऑफ़लाइन है" घोषित करता है, जो मॉनिटर के ठीक होने पर खुद सुलझ जाती है। |
| 2 | जाँचें कि _मॉनिटर का नाम_ ऑनलाइन है या नहीं | पहली क्वेरी में डेटा है | मॉनिटर को **कार्यरत** चिह्नित करता है। |

> [!IMPORTANT]
> `0` का मान भी डेटा है, इसलिए जो मेट्रिक अक्सर शून्य रहता है, जैसे रीस्टार्ट या त्रुटियाँ, वह मॉनिटर को ऑफ़लाइन नहीं करता। किसी मान पर अलर्ट के लिए किसी टेम्पलेट से शुरू करें या थ्रेशोल्ड वाला मानदंड जोड़ें। जब कोई डेटा आता ही नहीं और कोई मानदंड मेल नहीं खाता, तो मॉनिटर अपनी स्थिति बनाए रखता है और खुली घटनाएँ खुली रहती हैं: चुप्पी सुधार नहीं है। यही उस एक संसाधन पर भी लागू है जो दूसरों के रिपोर्ट करते रहने पर चुप हो जाता है, जब तक वह फिर से रिपोर्ट न करे, संग्रहीत न किया जाए या 24 घंटे चुप न रह चुका हो। वह समय जब OneUptime स्वयं डेटा प्राप्त नहीं कर रहा था, कभी भी डेटा की कमी नहीं माना जाता: जिस जाँच की विंडो में वह समय हो, वह प्रतीक्षा करती है, जैसा कि [जब OneUptime डेटा प्राप्त नहीं कर रहा हो](/docs/monitor/when-oneuptime-is-not-receiving) बताता है।

## Terraform

[OneUptime Terraform प्रोवाइडर](/docs/terraform/monitor-steps) स्टोरेज ऐरे मॉनिटर चरण के कॉन्फ़िगरेशन को `storage_array_monitor` एट्रिब्यूट में रखता है: `storageArrayMonitor` कॉन्फ़िगरेशन (`arrayIdentifier`, `storageSystem`, `resourceFilters`, `metricViewConfig`, `rollingTime`) का कच्चा JSON, `jsonencode()` से लिखा गया:

```hcl title="main.tf"
monitor_steps = [{
  storage_array_monitor = jsonencode({
    arrayIdentifier = "my-storage-array"
    storageSystem   = "purestorage.flasharray"
    resourceFilters = {}
    rollingTime     = "Past 15 Minutes"
    metricViewConfig = {
      queryConfigs = [{
        metricAliasData = { metricVariable = "capacity_used_percent", title = "Capacity Used", description = "", legend = "" }
        metricQueryData = {
          filterData = {
            metricName     = "purefa_array_space_utilization"
            attributes     = {}
            aggegationType = "Max"
            aggregateBy    = {}
          }
        }
      }]
      formulaConfigs = []
    }
  })
  criteria = [ /* ... */ ]
}]
```

`arrayIdentifier` ऐरे का `storage.array.name` है - वह `STORAGE_ARRAY_NAME` जिसके साथ एजेंट शुरू किया गया था - न कि उसकी OneUptime ID। `storageSystem` `purestorage.flasharray`, `purestorage.flashblade`, `dell.powerstore`, `dell.powermax`, `dell.powerscale`, `netapp.ontap`, `hpe.3par` या `hpe.nimble` है। यह तय करता है कि फ़ॉर्म कौन सा कैटलॉग और टेम्पलेट दिखाता है, और वॉल्यूम या हार्डवेयर फ़िल्टर कौन सा लेबल पढ़ता है।

## समस्या निवारण

:::details ऐरे स्टोरेज ऐरे सूची में नहीं है
ऐरे एजेंट के डेटा से खुद पंजीकृत होते हैं। जाँचें कि एजेंट चल रहा है और डेटा भेज रहा है ([Storage Array Agent गाइड](/docs/telemetry/storage-arrays) देखें), और कि `STORAGE_ARRAY_NAME` सेट है।
:::

:::details कोई अलर्ट या हार्डवेयर टेम्पलेट कभी ट्रिगर नहीं होता
यह स्वस्थ स्थिति है। `purefa_alerts_open`, `purefa_hw_component_status`, `purefa_drive_capacity_bytes` और `purefa_host_connectivity_info` अपनी स्थिति एक लेबल में रखते हैं, और किसी खराब स्थिति पर फ़िल्टर की गई सीरीज़ (`severity=critical`, `component_status=failed`) तभी तक मौजूद रहती है जब तक कुछ उस स्थिति में है। किसी टेम्पलेट के पीछे की सीरीज़ देखने के लिए, **मेट्रिक्स** पेज पर उसकी क्वेरी बिना फ़िल्टर के चलाएँ।
:::

:::details लेटेंसी मॉनिटर गलत पढ़ता है
Pure रीड, राइट, मिरर्ड-राइट, SAN, क्यू और QoS आँकड़े एक ही मेट्रिक नाम पर रखता है, जिन्हें केवल `dimension` लेबल अलग करता है, और `dimension` फ़िल्टर के बिना क्वेरी उन सभी का औसत निकालती है। एक डाइमेंशन पर फ़िल्टर करें, जैसे टेम्पलेट और फ़ॉर्म का कैटलॉग करते हैं। प्रति-वॉल्यूम और प्रति-होस्ट सीरीज़ केवल `usec_per_read_op`, `usec_per_write_op` और `usec_per_mirrored_write_op` रखती हैं: एजेंट सीरीज़ बचाने के लिए बाकी हटा देता है, और केवल ऐरे-स्तर का `purefa_array_performance_latency_usec` सभी रखता है।
:::

:::details EMS इवेंट वाला ONTAP टेम्पलेट कभी ट्रिगर नहीं होता
EMS टेम्पलेट तभी ट्रिगर होता है जब उसकी तरह का कोई इवेंट उसकी विंडो में हो: Harvest किसी इवेंट को एक ही बार एक्सपोर्ट करता है, उस पोल के लिए जिसने उसे इकट्ठा किया। जाँचें कि एजेंट का Harvest `Ems` कलेक्टर चलाता है (साथ आने वाली फ़ाइलों में चलाता है), और कि इवेंट Harvest की डिफ़ॉल्ट सूची में है: `sk.panic`, `disk.outOfService` और alert और emergency इवेंट उसमें हैं। ONTAP की जो ख़राबी बनी रहती है (ख़राब डिस्क, शेल्फ़ की त्रुटि, अपने पार्टनर का काम न संभाल सकने वाला नोड), उस पर उसका खुली-समस्या वाला टेम्पलेट भी नज़र रखता है, जो ONTAP के उसे क्लियर करने तक खुला रहता है।
:::

:::details 1 मिनट की विंडो कोई डेटा नहीं दिखाती
एजेंट वॉल्यूम, होस्ट और पॉड को हर 2 मिनट में, FlashBlade के फ़ाइल सिस्टम और बकेट को हर 5 में, और FlashArray डायरेक्टरी को हर 30 में पढ़ता है, इसलिए 1 मिनट की विंडो में कोई सैंपल न हो, ऐसा हो सकता है। 5 मिनट या ज़्यादा का उपयोग करें: फ़ाइल सिस्टम और बकेट के लिए 15, डायरेक्टरी के लिए 60।
:::

:::details PowerMax मॉनिटर कोई डेटा नहीं दिखाता
एक प्रोब PowerMax को हर 5 मिनट में पढ़ता है, इसलिए 10 मिनट या उससे ज़्यादा की विंडो का उपयोग करें। प्रतिक्रिया समय, IOPS और थ्रूपुट के लिए Unisphere का परफ़ॉर्मेंस संग्रह ज़रूरी है, जिस पर **Performance Collection Off** टेम्पलेट नज़र रखता है, और किसी वॉल्यूम के आँकड़ों के लिए ज़रूरी है कि उसका स्टोरेज समूह Unisphere में रीयल-टाइम के लिए पंजीकृत हो। **उत्पाद → बुनियादी ढांचा → स्टोरेज ऐरे → कनेक्शन** के अंतर्गत कनेक्शन का पेज बताता है कि उसका पिछला संग्रह क्या नहीं पढ़ सका।
:::

:::details हर वॉल्यूम के बजाय पूरे ऐरे के लिए एक बार घटना ट्रिगर होती है
क्वेरी को ऑब्जेक्ट के लेबल से समूहित करें: वॉल्यूम, पॉड, डायरेक्टरी, फ़ाइल सिस्टम और बकेट के लिए `name`, होस्ट के लिए `host`, और FlashArray हार्डवेयर के लिए `component_name`; PowerMax पर `storage_group`, `volume`, `component` या `srdf_group`। Pure और PowerMax के लेबल में कोई प्रीफ़िक्स नहीं होता, इसलिए `resource.name` किसी से मेल नहीं खाता।
:::

## अगले कदम

:::cards
- [स्टोरेज ऐरे एजेंट](/docs/telemetry/storage-arrays): मेट्रिक्स भेजने वाला एजेंट इंस्टॉल करें।
- [Ceph मॉनिटर](/docs/monitor/ceph-monitor): Ceph स्टोरेज क्लस्टर के लिए उसी तरह का मॉनिटर।
- [मेट्रिक्स मॉनिटर](/docs/monitor/metrics-monitor): किसी भी स्रोत के किसी भी मेट्रिक पर अलर्ट करें।
- [घटनाओं का अवलोकन](/docs/incidents/index): मानदंड के घटना घोषित करने के बाद क्या होता है।
:::
