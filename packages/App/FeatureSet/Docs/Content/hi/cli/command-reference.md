# कमांड संदर्भ

`oneuptime` CLI की हर कमांड, उसके आर्ग्युमेंट, विकल्पों और डिफ़ॉल्ट के साथ। अपने टर्मिनल में यही देखने के लिए किसी भी कमांड में `--help` जोड़ें।

:::cards
- [ग्लोबल विकल्प](#ग्लोबल-विकल्प): वे विकल्प जो हर कमांड लेती है।
- [लॉगिन और कॉन्टेक्स्ट](#लॉगिन-और-कॉन्टेक्स्ट): login और context कमांड।
- [संसाधन कमांड](#संसाधन-कमांड): हर संसाधन के संचालन, फ़ील्ड और कार्रवाइयाँ।
- [अन्य कमांड](#अन्य-कमांड): deploy, dbt upload, dsym upload, data-checks apply, whoami, resources, version और help।
:::

## कमांड

```mermaid title="oneuptime CLI की कमांड"
flowchart LR
    O["oneuptime"] --> L["login"]
    O --> C["context"]
    C --> C1["list<br/>use<br/>current<br/>delete"]
    O --> R["incident, monitor<br/>और हर संसाधन"]
    R --> R1["list<br/>get<br/>create<br/>update<br/>delete<br/>count<br/>count-by-group<br/>fields"]
    R --> R2["acknowledge<br/>resolve<br/>start<br/>end<br/>add-note"]
    O --> D["dbt"]
    D --> D1["upload"]
    O --> S["dsym"]
    S --> S1["upload"]
    O --> U["deploy<br/>whoami<br/>resources<br/>version<br/>help"]
```

## ग्लोबल विकल्प

| विकल्प | यह क्या करता है | डिफ़ॉल्ट |
| --- | --- | --- |
| `--api-key <key>` | इस कमांड के लिए API कुंजी | `ONEUPTIME_API_KEY`, फिर कॉन्टेक्स्ट की कुंजी |
| `--url <url>` | इस कमांड के लिए आपके OneUptime का पता | `ONEUPTIME_URL`, फिर कॉन्टेक्स्ट का URL |
| `--context <name>` | इस कमांड के लिए उपयोग होने वाला सहेजा कॉन्टेक्स्ट | मौजूदा कॉन्टेक्स्ट |
| `-o, --output <format>` | `json`, `table`, `wide` या `yaml` | टर्मिनल में `table`, पाइप में `json` |
| `--json` | `-o json` के समान | |
| `-q, --quiet` | केवल संसाधन आईडी प्रिंट करता है, प्रति पंक्ति एक | |
| `--no-color` | बिना रंगों के प्रिंट करता है | रंगों के साथ, जब तक `NO_COLOR` सेट न हो |
| `-V, --version` | CLI का संस्करण प्रिंट करता है | |
| `-h, --help` | किसी कमांड की सहायता दिखाता है | |

विकल्प कमांड से पहले या बाद में आते हैं: `oneuptime --context staging incident list` और `oneuptime incident list --context staging` एक ही काम करते हैं।

हर कमांड `-o` और `--json` लेती है, इसलिए नीचे की टेबल उन्हें छोड़ देती हैं। जिस कमांड का जवाब एक वाक्य है, जैसे `delete`, वह वाक्य प्रिंट करती है, जब तक `-o json` या `--json` JSON न माँगे: [आउटपुट प्रारूप](/docs/cli/output-formats#json) देखें।

## लॉगिन और कॉन्टेक्स्ट

### `oneuptime login`

API कुंजी और पते को सत्यापित करके कॉन्टेक्स्ट के रूप में सहेजती है और उसे वर्तमान कॉन्टेक्स्ट बनाती है। [लॉग इन करें](/docs/cli/authentication#लॉग-इन-करें) देखें।

```bash
oneuptime login [api-key] [instance-url] [--context-name <name>] [--api-key-stdin] [--skip-verify]
```

| आर्ग्युमेंट या विकल्प | ज़रूरी | यह क्या है | डिफ़ॉल्ट |
| --- | --- | --- | --- |
| `[api-key]` | नहीं | आपके प्रोजेक्ट की एक API कुंजी (न देने पर पूछी जाती है) | |
| `[instance-url]` | नहीं | आपके OneUptime का पता, जैसे `https://oneuptime.com` | |
| `--context-name <name>` | नहीं | वह नाम जिससे कॉन्टेक्स्ट सहेजा जाता है | `default` |
| `--api-key-stdin` | नहीं | स्टैंडर्ड इनपुट से API कुंजी पढ़ें | |
| `--skip-verify` | नहीं | OneUptime के विरुद्ध सत्यापित किए बिना क्रेडेंशियल सहेजें | |

### `oneuptime context list`

सहेजे गए कॉन्टेक्स्ट सूचीबद्ध करती है; `*` मौजूदा कॉन्टेक्स्ट को चिह्नित करता है। API कुंजियाँ कभी सूचीबद्ध नहीं होतीं: JSON हर कॉन्टेक्स्ट का `name`, `apiUrl` और `isCurrent` देता है।

```bash
oneuptime context list
```

### `oneuptime context use`

किसी सहेजे कॉन्टेक्स्ट को मौजूदा बनाती है।

```bash
oneuptime context use <name>
```

| आर्ग्युमेंट | ज़रूरी | यह क्या है |
| --- | --- | --- |
| `<name>` | हाँ | किसी सहेजे कॉन्टेक्स्ट का नाम |

### `oneuptime context current`

मौजूदा कॉन्टेक्स्ट का नाम और URL दिखाती है, और उसकी API कुंजी, जिसमें पहले चार और आखिरी चार अक्षरों को छोड़कर सब छिपा होता है।

```bash
oneuptime context current
```

### `oneuptime context delete`

सहेजा कॉन्टेक्स्ट हटाती है। अगर वह मौजूदा था, तो बचा हुआ पहला कॉन्टेक्स्ट मौजूदा बन जाता है।

```bash
oneuptime context delete <name>
```

| आर्ग्युमेंट | ज़रूरी | यह क्या है |
| --- | --- | --- |
| `<name>` | हाँ | किसी सहेजे कॉन्टेक्स्ट का नाम |

## संसाधन कमांड

`<resource>` किसी तरह के रिकॉर्ड की कमांड है, [संसाधन](#संसाधन) टेबल से, जैसे `incident` या `monitor`। किसी संसाधन के पास वे संचालन होते हैं जो API उसके लिए लेता है, ज़्यादातर के पास सभी सात, और `oneuptime <resource> --help` उसके अपने संचालन सूचीबद्ध करती है। उदाहरणों के लिए [संसाधन संचालन](/docs/cli/resource-operations) देखें।

### `oneuptime <resource> list`

रिकॉर्ड सूचीबद्ध करती है, सबसे नए पहले। लेबल इसके बजाय नाम के क्रम में सूचीबद्ध होते हैं, संख्या वाले लेबल पहले (`2. Team` पहले, `10. Owner` बाद में)। जिन रिकॉर्ड का क्रम आप खींचकर तय करते हैं, जैसे घटना स्थितियाँ, वे उसी क्रम में सूचीबद्ध होते हैं।

```bash
oneuptime <resource> list [--query <json>] [--limit <n>] [--skip <n>] [--sort <json>] [--fields <names>] [--all]
```

| विकल्प | यह क्या करता है | डिफ़ॉल्ट |
| --- | --- | --- |
| `--query <json>` | एक फ़िल्टर, JSON के रूप में | हर वह रिकॉर्ड जिसे कुंजी पढ़ सकती है |
| `--limit <n>` | लौटाए जाने वाले अधिकतम रिकॉर्ड, 10,000 तक | `10` |
| `--skip <n>` | पहले कितने रिकॉर्ड छोड़ने हैं | `0` |
| `--sort <json>` | क्रम, JSON के रूप में: `{"<field>":"ASC"}` या `{"<field>":"DESC"}` | सबसे नए पहले |
| `--fields <names>` | लौटाए जाने वाले फ़ील्ड, कॉमा से अलग किए हुए; किसी जुड़े हुए रिकॉर्ड का फ़ील्ड बिंदु के बाद, जैसे `currentIncidentState.name` में | हर वह फ़ील्ड जिसे कुंजी पढ़ सकती है |
| `--all` | हर मेल खाने वाला रिकॉर्ड, एक बार में 100, 100,000 तक, `--limit` और `--skip` की जगह। केवल रिकॉर्ड के लिए: टेलीमेट्री में `--all` नहीं है | |

### `oneuptime <resource> get`

एक रिकॉर्ड पढ़ती है।

```bash
oneuptime <resource> get <id> [--fields <names>]
```

| आर्ग्युमेंट या विकल्प | ज़रूरी | यह क्या है |
| --- | --- | --- |
| `<id>` | हाँ | रिकॉर्ड की ID, एक UUID |
| `--fields <names>` | नहीं | लौटाए जाने वाले फ़ील्ड, कॉमा से अलग किए हुए। डिफ़ॉल्ट: हर वह फ़ील्ड जिसे कुंजी पढ़ सकती है |

### `oneuptime <resource> create`

एक रिकॉर्ड बनाती है और उसे प्रिंट करती है।

```bash
oneuptime <resource> create [--<field> <value>]... [--data <json>] [--file <path>]
```

| विकल्प | ज़रूरी | यह क्या है |
| --- | --- | --- |
| `--<field> <value>` | वे फ़ील्ड जिन्हें बनाते समय देना ज़रूरी है | किसी फ़ील्ड का मान: `--title <text>`, `--incident-severity-id <id>`, `--labels <ids>`। `oneuptime <resource> create --help` इन्हें सूचीबद्ध करती है। केवल रिकॉर्ड के लिए |
| `--data <json>` | नहीं | रिकॉर्ड, JSON के रूप में |
| `--file <path>` | नहीं | रिकॉर्ड वाली JSON फ़ाइल। `--data` के साथ दी जाए, तो फ़ाइल उपयोग होती है |

फ़्लैग `--data` या `--file` के ऊपर लागू होते हैं। जो फ़ील्ड किसी व्यक्ति को यूज़र ID से बताता है, उसका एक फ़्लैग ऐसा भी है जो उसे ईमेल पते से बताता है: `--user-email`, `--user-id` के बगल में।

### `oneuptime <resource> update`

आपके दिए फ़ील्ड बदलती है।

```bash
oneuptime <resource> update <id> [--<field> <value>]... [--data <json>] [--file <path>]
```

| आर्ग्युमेंट या विकल्प | ज़रूरी | यह क्या है |
| --- | --- | --- |
| `<id>` | हाँ | रिकॉर्ड की ID |
| `--<field> <value>` | नहीं | बदलने वाला फ़ील्ड: `oneuptime <resource> update --help` इन्हें सूचीबद्ध करती है। केवल रिकॉर्ड के लिए |
| `--data <json>` | नहीं | बदलने वाले फ़ील्ड, JSON के रूप में |
| `--file <path>` | नहीं | बदलने वाले फ़ील्ड वाली JSON फ़ाइल। `--data` के साथ दी जाए, तो फ़ाइल उपयोग होती है |

### `oneuptime <resource> delete`

रिकॉर्ड हटाती है। टर्मिनल में पुष्टि मांगती है और गैर-इंटरैक्टिव मोड में `--force` या `-y` की आवश्यकता होती है।

```bash
oneuptime <resource> delete <id> [--force] [-y, --yes] [--workflows-run-as <value>] [--workflows-run-as-custom-role-id <id>]
```

| आर्ग्युमेंट या विकल्प | ज़रूरी | यह क्या है |
| --- | --- | --- |
| `<id>` | हाँ | रिकॉर्ड की ID |
| `--force` | नहीं | पुष्टि छोड़ें (गैर-इंटरैक्टिव मोड में आवश्यक) |
| `-y, --yes` | नहीं | पुष्टि छोड़ें (`--force` का उपनाम) |
| `--workflows-run-as <value>` | नहीं | केवल कस्टम भूमिकाएँ: भूमिका मिटने के बाद, उसके रूप में चलने वाले वर्कफ़्लो किस रूप में चलें, `Default` या `CustomRole`। जिस भूमिका के रूप में वर्कफ़्लो चलते हैं, वह इसी फ़्लैग के साथ मिटती है |
| `--workflows-run-as-custom-role-id <id>` | नहीं | केवल कस्टम भूमिकाएँ: `--workflows-run-as CustomRole` के साथ, वह दूसरी कस्टम भूमिका जिसके रूप में वे चलें |

### `oneuptime <resource> count`

रिकॉर्ड गिनती है, और संख्या प्रिंट करती है।

```bash
oneuptime <resource> count [--query <json>]
```

| विकल्प | ज़रूरी | यह क्या है |
| --- | --- | --- |
| `--query <json>` | नहीं | एक फ़िल्टर, JSON के रूप में। इसके बिना, हर वह रिकॉर्ड जिसे कुंजी पढ़ सकती है |

### `oneuptime <resource> count-by-group`

एक से तीन फ़ील्ड के मानों के अनुसार रिकॉर्ड गिनती है, और हर मान के लिए उसकी गिनती के साथ एक पंक्ति प्रिंट करती है, सबसे बड़े पहले, 1,000 पंक्तियों तक।

```bash
oneuptime <resource> count-by-group --group-by <fields> [--query <json>]
```

| विकल्प | ज़रूरी | यह क्या है |
| --- | --- | --- |
| `--group-by <fields>` | हाँ | एक से तीन फ़ील्ड, कॉमा से अलग किए हुए, जैसे `currentIncidentStateId`। `oneuptime <resource> count-by-group --help` वे फ़ील्ड सूचीबद्ध करती है जिनके अनुसार कोई संसाधन समूह बनाता है |
| `--query <json>` | नहीं | एक फ़िल्टर, JSON के रूप में। इसके बिना, हर वह रिकॉर्ड जिसे कुंजी पढ़ सकती है |

### `oneuptime <resource> fields`

संसाधन के फ़ील्ड सूचीबद्ध करती है: हर एक किस काम का है, उसका प्रकार, क्या बनाते समय उसे देना ज़रूरी है, और वह फ़्लैग जो उसे सेट करता है। यह उन्हें खुद CLI से पढ़ती है, बिना API कुंजी और बिना अनुरोध के।

```bash
oneuptime <resource> fields
```

### `oneuptime <resource> acknowledge`

किसी घटना, अलर्ट या उनमें से किसी के एपिसोड को आपके प्रोजेक्ट की स्वीकार की गई स्थिति में ले जाती है, जैसे डैशबोर्ड का बटन करता है। जो रिकॉर्ड पहले से स्वीकार किया जा चुका है, या उससे आगे है, उसे वैसा ही छोड़ दिया जाता है।

```bash
oneuptime <resource> acknowledge <id>
```

| आर्ग्युमेंट | ज़रूरी | यह क्या है |
| --- | --- | --- |
| `<id>` | हाँ | रिकॉर्ड की ID |

### `oneuptime <resource> resolve`

किसी घटना, अलर्ट या उनमें से किसी के एपिसोड को आपके प्रोजेक्ट की हल हो चुकी स्थिति में ले जाती है।

```bash
oneuptime <resource> resolve <id>
```

| आर्ग्युमेंट | ज़रूरी | यह क्या है |
| --- | --- | --- |
| `<id>` | हाँ | रिकॉर्ड की ID |

### `oneuptime <resource> start`

किसी रखरखाव इवेंट को आपके प्रोजेक्ट की जारी स्थिति में ले जाती है।

```bash
oneuptime <resource> start <id>
```

| आर्ग्युमेंट | ज़रूरी | यह क्या है |
| --- | --- | --- |
| `<id>` | हाँ | इवेंट की ID |

### `oneuptime <resource> end`

किसी रखरखाव इवेंट को आपके प्रोजेक्ट की समाप्त स्थिति में ले जाती है।

```bash
oneuptime <resource> end <id>
```

| आर्ग्युमेंट | ज़रूरी | यह क्या है |
| --- | --- | --- |
| `<id>` | हाँ | इवेंट की ID |

### `oneuptime <resource> add-note`

किसी घटना, अलर्ट, उनमें से किसी के एपिसोड या किसी रखरखाव इवेंट में नोट जोड़ती है।

```bash
oneuptime <resource> add-note <id> --note <markdown> [--public]
```

| आर्ग्युमेंट या विकल्प | ज़रूरी | यह क्या है |
| --- | --- | --- |
| `<id>` | हाँ | रिकॉर्ड की ID |
| `--note <markdown>` | हाँ | नोट, Markdown में |
| `--public` | नहीं | इसे रिकॉर्ड के स्थिति पृष्ठों पर पोस्ट करता है, जहाँ उसके सब्सक्राइबर को बताया जाता है। केवल घटनाएँ, उनके एपिसोड और अनुसूचित रखरखाव |

### `oneuptime <resource> breakdown`

केवल `cloud-cost` के लिए। किसी अवधि में क्लाउड की लागत कितनी रही, वैसे बँटी हुई जैसे **क्लाउड → खर्च → लागत** उसे बाँटता है, हर पंक्ति के बगल में पिछली अवधि के साथ: सेवा, क्षेत्र, खाते, संसाधन, ऐप प्लेटफ़ॉर्म परिवेश, ऐप, किसी टैग के मान या किसी लागत व्यू के समूहों के अनुसार। यह वैसे पढ़ता है जैसे कुंजी लागत पढ़ सकती है। देखें [रिपोर्ट और एक्सपोर्ट](/docs/telemetry/cloud-costs#रिपोर्ट-और-एक्सपोर्ट)।

```bash
oneuptime <resource> breakdown [--by <dimension>] [--tag-key <key>] [--view <id>] [--period <period>] [--start-date <date>] [--end-date <date>] [--account <id...>] [--currency <code>] [--basis <basis>] [--no-compare] [--csv]
```

| विकल्प | ज़रूरी | यह क्या है | डिफ़ॉल्ट |
| --- | --- | --- | --- |
| `--by <dimension>` | नहीं | खर्च को किसके अनुसार बाँटना है: `service`, `region`, `account`, `resource`, `environment`, `app`, `tag` या `group` | `service` |
| `--tag-key <key>` | `--by tag` के साथ | वह टैग जिसके मानों के अनुसार खर्च बाँटा जाता है, जैसे `team` | |
| `--view <id>` | `--by group` के साथ | वह लागत व्यू जिसके समूहों के अनुसार खर्च बाँटा जाता है | |
| `--period <period>` | नहीं | पढ़े जाने वाले दिन: `this-month`, `last-month`, `last-week` या `last-30-days`, UTC कैलेंडर के अनुसार | `this-month` |
| `--start-date <date>` | नहीं | पहला दिन, जैसे `2026-11-01`, `--period` की जगह | |
| `--end-date <date>` | नहीं | आख़िरी दिन, जैसे `2026-11-30`, `--start-date` के साथ | |
| `--account <id...>` | नहीं | सिर्फ़ इस क्लाउड खाते की लागत; ज़्यादा के लिए इसे दोहराएँ | सभी खाते |
| `--currency <code>` | नहीं | मुद्रा, जैसे `USD` | वह जिसमें आपके ज़्यादातर खातों का बिल बनता है |
| `--basis <basis>` | नहीं | लागत आधार: `billed`, `amortized` या `net` | प्रोजेक्ट का आधार |
| `--no-compare` | नहीं | पिछली अवधि को छोड़ देता है | |
| `--csv` | नहीं | वह CSV प्रिंट करता है जो लागत पेज का **CSV डाउनलोड करें** देता है | |

### `oneuptime <resource> export`

केवल `cloud-cost` के लिए। किसी अवधि की हर लागत FOCUS 1.2 फ़ाइल के रूप में, उन वित्त टूल के लिए जो FOCUS पढ़ते हैं। एक बार में ज़्यादा से ज़्यादा 93 दिन। देखें [FOCUS](/docs/telemetry/cloud-costs#focus)।

```bash
oneuptime <resource> export [--period <period>] [--start-date <date>] [--end-date <date>] [--account <id...>] [--file <path>]
```

| विकल्प | ज़रूरी | यह क्या है | डिफ़ॉल्ट |
| --- | --- | --- | --- |
| `--period <period>` | नहीं | एक्सपोर्ट किए जाने वाले दिन: `this-month`, `last-month`, `last-week` या `last-30-days` | `last-month` |
| `--start-date <date>` | नहीं | पहला दिन, जैसे `2026-10-01`, `--period` की जगह | |
| `--end-date <date>` | नहीं | आख़िरी दिन, जैसे `2026-12-31`, `--start-date` के साथ | |
| `--account <id...>` | नहीं | सिर्फ़ इस क्लाउड खाते की लागत; ज़्यादा के लिए इसे दोहराएँ | सभी खाते |
| `--file <path>` | नहीं | फ़ाइल यहाँ लिखता है | मानक आउटपुट |

### संसाधन

OneUptime API का हर संसाधन एक कमांड है, उन संचालनों के साथ जो API उसके लिए लेता है, `fields` के साथ, और जिन रिकॉर्ड के पास कार्रवाइयाँ हैं, उनकी कार्रवाइयों के साथ:

{{CLI_RESOURCE_COMMANDS}}

CLI, OneUptime के साथ रिलीज़ होता है, इसलिए `oneuptime resources` आपके इंस्टॉल किए संस्करण की कमांड सूचीबद्ध करता है।

### API अनुरोध

हर संचालन API को एक अनुरोध है, जिसमें कुंजी `APIKey` हेडर में होती है। `<path>` संसाधन का API पाथ है, जो `oneuptime resources` से मिलता है: `incident` के लिए `/incident`, `on-call-policy` के लिए `/on-call-duty-policy`।

| संचालन | अनुरोध | बॉडी |
| --- | --- | --- |
| `list` | `POST /api/<path>/get-list` | `query`, `select`, `skip`, `limit` और `sort` |
| `get` | `POST /api/<path>/<id>/get-item` | `select` |
| `create` | `POST /api/<path>` | `{"data": ...}` |
| `update` | `PUT /api/<path>/<id>/` | `{"data": ...}` |
| `delete` | `DELETE /api/<path>/<id>/` | कोई नहीं, या `--workflows-run-as` के साथ `miscDataProps` |
| `count` | `POST /api/<path>/count` | `query` |
| `count-by-group` | `POST /api/<path>/count-by-group` | `query` और `groupBy` |

कोई कार्रवाई आपके प्रोजेक्ट की स्थितियाँ और रिकॉर्ड पढ़ती है, फिर रिकॉर्ड की स्थिति टाइमलाइन में एक पंक्ति बनाती है, जैसे डैशबोर्ड का बटन करता है: किसी घटना पर `acknowledge` एक `incident-state-timeline` बनाता है। `add-note` एक `incident-internal-note` बनाता है, या `--public` के साथ एक `incident-public-note`। ईमेल फ़्लैग पहले उस पते वाले प्रोजेक्ट के टीम सदस्यों को सूचीबद्ध करता है। जब OneUptime कोई ऐसा फ़ील्ड अस्वीकार करता है जिसे कुंजी पढ़ नहीं सकती, तो list या get उसके बिना फिर से माँगता है।

## अन्य कमांड

### `oneuptime deploy`

किसी पाइपलाइन से एक डिप्लॉय, या कोई दूसरा बदलाव, रिकॉर्ड करती है: यह सेवा के चार्ट पर दिखाया जाता है और OneUptime AI किसी घटना की जांच करते समय इसे पढ़ता है। यह API कुंजी से नहीं, बल्कि टेलीमेट्री इंजेशन कुंजी से लिखती है। [डिप्लॉय और बदलाव](/docs/telemetry/change-events) देखें।

```bash
oneuptime deploy [--service <name>] [--service-version <version>] [--previous-version <version>] [--commit <sha>] [--repository <url>] [--branch <name>] [--pull-request <number>] [--environment <name>] [--title <title>] [--description <text>] [--type <type>] [--time <time>] [--attribute <key=value...>] [--ingestion-key <key>]
```

| विकल्प | ज़रूरी | यह क्या है | डिफ़ॉल्ट |
| --- | --- | --- | --- |
| `--service <name>` | नहीं | वह सेवा जिसे डिप्लॉय किया गया | पूरे प्रोजेक्ट का बदलाव |
| `--service-version <version>` | नहीं | डिप्लॉय किया गया संस्करण | |
| `--previous-version <version>` | नहीं | वह संस्करण जिसकी जगह इसने ली | |
| `--commit <sha>` | नहीं | डिप्लॉय किया गया कमिट | |
| `--repository <url>` | नहीं | वह रिपॉजिटरी जिसमें कमिट है | |
| `--branch <name>` | नहीं | डिप्लॉय की गई ब्रांच | |
| `--pull-request <number>` | नहीं | डिप्लॉय किया गया पुल रिक्वेस्ट | |
| `--environment <name>` | नहीं | वह एनवायरनमेंट जिसमें डिप्लॉय किया गया | |
| `--title <title>` | नहीं | बदलाव का शीर्षक; डिप्लॉय के अलावा किसी दूसरे प्रकार के बदलाव के लिए यह ज़रूरी है | `Deploy <version>` |
| `--description <text>` | नहीं | बदलाव का विवरण | |
| `--type <type>` | नहीं | बदलाव का प्रकार, जैसे `config-change` या `rollback` | `deployment` |
| `--time <time>` | नहीं | यह कब हुआ, जैसे `2026-10-19T10:00:00Z` | अभी |
| `--attribute <key=value...>` | नहीं | और एट्रिब्यूट, `key=value` के रूप में, एक या ज़्यादा | |
| `--ingestion-key <key>` | नहीं | प्रोजेक्ट की एक टेलीमेट्री इंजेशन कुंजी | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime dbt upload`

किसी बिल्ड के बाद, CI या किसी dbt Cloud जॉब से, किसी dbt प्रोजेक्ट के आर्टिफ़ैक्ट डेटा अवलोकनीयता को भेजती है। उसके मॉडल उन टेबल पर अपनी वंशावली के साथ दिखते हैं जिन्हें वे बनाते हैं, उसके टेस्ट OneUptime की जाँचों के बगल में दिखते हैं और अलर्ट बना सकते हैं, और हर बिल्ड प्रोजेक्ट की पाइपलाइन का एक रन होता है। यह dbt के टार्गेट फ़ोल्डर से `manifest.json` और `run_results.json` पढ़ती है, उनमें से सिर्फ़ वही भेजती है जो डेटा अवलोकनीयता पढ़ती है, और API कुंजी से नहीं, बल्कि टेलीमेट्री इंजेशन कुंजी से लिखती है। आपके डैशबोर्ड में डेटा अवलोकनीयता का दस्तावेज़ीकरण पेज इसे एक CI जॉब में दिखाता है।

```bash
oneuptime dbt upload [--target-path <dir>] [--manifest <file>] [--run-results <file>] [--project <name>] [--ingestion-key <key>]
```

| विकल्प | ज़रूरी | यह क्या है | डिफ़ॉल्ट |
| --- | --- | --- | --- |
| `--target-path <dir>` | नहीं | वह फ़ोल्डर जिसमें dbt ने अपने आर्टिफ़ैक्ट लिखे | `target` |
| `--manifest <file>` | नहीं | भेजा जाने वाला मैनिफ़ेस्ट | टार्गेट फ़ोल्डर में `manifest.json` |
| `--run-results <file>` | नहीं | भेजे जाने वाले रन के नतीजे | टार्गेट फ़ोल्डर में `run_results.json` |
| `--project <name>` | नहीं | dbt प्रोजेक्ट का नाम, जिसकी ज़रूरत तभी है जब कोई मैनिफ़ेस्ट न भेजा जाए | मैनिफ़ेस्ट का प्रोजेक्ट |
| `--ingestion-key <key>` | नहीं | प्रोजेक्ट की एक टेलीमेट्री इंजेशन कुंजी | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime dsym upload`

किसी बिल्ड के बाद, CI या Xcode के किसी बिल्ड फ़ेज़ से, किसी iOS ऐप के dSYM भेजती है, ताकि **अपवाद** में उसके क्रैश और हैंग के फ़्रेम उनके फ़ंक्शन के नाम से दिखें और एक रिलीज़ से अगली रिलीज़ तक उन्हीं फ़ंक्शन के आधार पर समूहों में रखे जाएँ। यह हर dSYM को आपकी मशीन पर ही पढ़ती है: एक `.dSYM` बंडल, ऐसे बंडलों वाला कोई फ़ोल्डर, जैसे किसी आर्काइव का `dSYMs` फ़ोल्डर, उनकी कोई zip फ़ाइल, जैसी App Store Connect देता है, या किसी dSYM की DWARF फ़ाइल। यह हर बाइनरी का सिर्फ़ UUID, आर्किटेक्चर और फ़ंक्शन के नाम भेजती है, और API कुंजी से नहीं, बल्कि टेलीमेट्री इंजेशन कुंजी से लिखती है। जिस बाइनरी से उसके फ़ंक्शन हटा दिए गए हों, उसे एक चेतावनी के साथ छोड़ दिया जाता है। जब OneUptime व्यस्त हो और इंतज़ार करने को कहे, तो यह उतनी देर इंतज़ार करती है जितना कहा गया हो, ज़्यादा से ज़्यादा एक मिनट, और उन्हें फिर से भेजती है; पाँचवीं कोशिश के बाद यह विफल हो जाती है। [अपने dSYM अपलोड करें](/docs/rum/mobile-setup#अपने-dsym-अपलोड-करें) देखें।

```bash
oneuptime dsym upload <paths...> [--app <name>] [--ingestion-key <key>]
```

| विकल्प | ज़रूरी | यह क्या है | डिफ़ॉल्ट |
| --- | --- | --- | --- |
| `--app <name>` | नहीं | वह ऐप जिसके ये dSYM हैं, उसके `service.name` के रूप में, जो इनके साथ रखा जाता है | |
| `--ingestion-key <key>` | नहीं | प्रोजेक्ट की एक टेलीमेट्री इंजेशन कुंजी | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime data-checks apply`

प्रोजेक्ट की डेटा जाँचों को एक YAML फ़ाइल से मिला देती है, ताकि वे किसी रिपॉज़िटरी में रखी जाएं और कोड की तरह समीक्षा की जाएं। फ़ाइल में कहीं भी गलती हो तो कुछ भी लागू नहीं होता और त्रुटि के साथ बाहर निकलती है। फ़ाइल का फ़ॉर्मैट [जांचें और मिलान](/docs/data-observability/checks) में है।

```bash
oneuptime data-checks apply <file> [--dry-run] [--prune]
```

| विकल्प | ज़रूरी | यह क्या है | डिफ़ॉल्ट |
| --- | --- | --- | --- |
| `--dry-run` | नहीं | बताता है कि क्या बदलेगा, और कुछ नहीं बदलता | बंद |
| `--prune` | नहीं | उन जाँचों को हटाता है जो पिछले apply ने बनाई थीं और जिनका नाम अब फ़ाइल में नहीं है | बंद |

### `oneuptime whoami`

वह URL और API कुंजी दिखाती है जिनका अगली कमांड उपयोग करेगी, कुंजी छिपी हुई, और वह कॉन्टेक्स्ट जिससे वे आते हैं। `--check` के बिना यह OneUptime को कॉल नहीं करती। [देखें कि CLI क्या उपयोग करेगा](/docs/cli/authentication#देखें-कि-cli-क्या-उपयोग-करेगा) देखें।

```bash
oneuptime whoami [--check]
```

| विकल्प | ज़रूरी | यह क्या है |
| --- | --- | --- |
| `--check` | नहीं | OneUptime से पूछता है कि वह कुंजी स्वीकार करता है या नहीं, और कुंजी का प्रोजेक्ट, आपके OneUptime का संस्करण और CLI का संस्करण दिखाता है |

### `oneuptime resources`

हर उस तरह के रिकॉर्ड को सूचीबद्ध करती है जिसके लिए CLI के पास कमांड है: उसकी कमांड, एकवचन और बहुवचन नाम, प्रकार और API पथ, और कुल संख्या। JSON हर एक का `name`, `singularName`, `pluralName`, `modelType`, `apiPath`, `operations` और `actions` देता है।

```bash
oneuptime resources [--type <type>] [--search <term>]
```

| विकल्प | ज़रूरी | यह क्या है | डिफ़ॉल्ट |
| --- | --- | --- | --- |
| `--type <type>` | नहीं | रिकॉर्ड के लिए `database`, टेलीमेट्री के लिए `analytics` | दोनों |
| `--search <term>` | नहीं | कमांड नाम, एकवचन या बहुवचन नाम, या API पथ के आधार पर संसाधन फ़िल्टर करती है | |

### `oneuptime doctor`

CLI क्रेडेंशियल, सर्वर पहुँच, CLI और सर्वर संस्करण मिलान, प्रमाणीकरण, और मास्टर API कुंजी होने पर, सर्वर की अपनी जाँचों को जो मिला उसकी जाँच करती है: वे निष्कर्ष जिन्हें Admin Dashboard में OneUptime स्वास्थ्य सूचीबद्ध करता है, `/api/admin/health/doctor` से।

```bash
oneuptime doctor [--json]
oneuptime doctor --compose [folder] [--logs] [--since <duration>] [--reference <reference>] [--all] [--fix] [--yes] [--bundle]
oneuptime doctor --kubernetes [-n <namespace>] [-r <release>] [--kube-context <context>] [--logs] [--since <duration>] [--component <component>] [--all]
```

जब सर्वर ठीक करने के लिए कोई निष्कर्ष सूचीबद्ध करता है, जैसे PostgreSQL का जवाब न देना, तब `server-health` जाँच विफल होती है, और कमांड कोड 1 के साथ बाहर निकलती है। जब कोई निष्कर्ष केवल देखने लायक हो, या सर्वर की कोई जाँच नहीं चल सकी हो, तब यह चेतावनी देती है, और यह तभी पास होती है जब सर्वर को कुछ भी गलत न मिला हो। हर निष्कर्ष अपने समाधान के साथ जाँच के नीचे छपता है। किसी दूसरी API कुंजी के साथ यह जाँच छोड़ दी जाती है।

`--json` के साथ, `server-health` जाँच में एक `findings` सूची होती है, हर निष्कर्ष के साथ सर्वर का स्थिर `id` (जैसे `postgres` या `setup-email`), `level` (`fix` या `warn`), `title`, `sentence`, `fix` और `link` (Admin Dashboard का वह पेज या गाइड जहाँ उसे ठीक किया जाता है), और उन जाँचों की एक `unchecked` सूची जो नहीं चल सकीं, हर जाँच के साथ `check`, `title` और `sentence`।

With `--compose` or `--kubernetes`, it checks an installation itself, with no API key. `--compose` runs the checks of `npm run doctor` in the folder OneUptime was installed in with Docker Compose, the one given or the current one: that folder's own checks, so always those of the release installed there. `--kubernetes` checks the Helm release that `kubectl` reaches, on any computer with `kubectl`, Windows included, with no bash, jq or curl: each pod and why one does not start or keeps restarting, the nodes they run on, the migrate Job of an upgrade, the PersistentVolumeClaims, autoscaling, what the chart found in your values, what OneUptime says is wrong with itself, asked inside the app pod, and whether the address people open reaches this OneUptime from your computer with a certificate it trusts. `--context` names the kubectl context there, as `--kube-context` does. `diagnose.sh` still checks the databases from inside their pods, resource use and the ingress, and writes the support bundle.

Both print what they found worst first, each finding with its fix, under the ids `npm run doctor` and `diagnose.sh` give them, and what OneUptime says is wrong with itself in the same words. With `--json` both print the run as one JSON document of one shape, the one `Scripts/Install/DoctorReport.schema.json` describes, whose `tool` is `npm-run-doctor` for `--compose` and `oneuptime-doctor` for `--kubernetes`. With `-q` they print nothing when all is well, and otherwise only what needs attention. Both exit with `0` when nothing needs fixing, `1` when something does, and `2` when the checks, or some of them, could not run, as `npm run doctor` and `diagnose.sh` do.

| Option | Required | What it is | Default |
| --- | --- | --- | --- |
| `--compose [folder]` | No | Check the OneUptime installed with Docker Compose in this folder, with the checks of `npm run doctor` | The current folder |
| `--kubernetes` | No | Check the OneUptime Helm release that `kubectl` reaches | |
| `-n, --namespace <namespace>` | No | With `--kubernetes`: the namespace OneUptime runs in | The namespace of the pods labelled `appname=oneuptime` |
| `-r, --release <release>` | No | With `--kubernetes`: the Helm release | Read from the app pod's labels |
| `--kube-context <context>` | No | With `--kubernetes`: the kubectl context to use | The current context |
| `--component <component>` | No | With `--kubernetes`: read the logs of this component only, such as `app` or `nginx` | Every component |
| `--all` | No | List the checks that passed too | |
| `--logs` | No | Show the errors each component logged | |
| `--since <duration>` | No | With `--logs`: how far back to read, such as `30m`, `6h` or `2d` | `1h` |
| `--reference <reference>` | No | With `--compose`: show the log lines that name the reference an error message gave | |
| `--fix` | No | With `--compose`: offer each fix it can make, and make it when you answer yes | |
| `--yes` | No | With `--fix`: make every fix it offers without asking | |
| `--bundle` | No | With `--compose`: also write one archive to attach to a support request. On Kubernetes, `diagnose.sh --bundle` writes it | |

### `oneuptime logs`

सेवा, गंभीरता, समय अवधि और टेक्स्ट खोज फ़िल्टर के साथ एप्लिकेशन लॉग क्वेरी और लाइव टेल करती है।

```bash
oneuptime logs [--service <name>] [--severity <level>] [--since <duration>] [--search <text>] [--limit <n>] [-f, --follow] [--interval <seconds>]
```

| विकल्प | ज़रूरी | यह क्या है | डिफ़ॉल्ट |
| --- | --- | --- | --- |
| `--service <name>` | नहीं | सेवा नाम या UUID द्वारा फ़िल्टर करें | |
| `--severity <level>` | नहीं | गंभीरता द्वारा फ़िल्टर करें: `Trace`, `Debug`, `Information`, `Warning`, `Error` या `Fatal` | |
| `--since <duration>` | नहीं | सापेक्ष अवधि जैसे `15m`, `1h`, `24h`, `7d`, या ISO टाइमस्टैम्प | `1h` |
| `--search <text>` | नहीं | इस टेक्स्ट से मेल खाने वाले लॉग संदेश फ़िल्टर करें | |
| `--limit <n>` | नहीं | प्रति क्वेरी अधिकतम लॉग प्रविष्टियों की संख्या | `50` |
| `-f, --follow` | नहीं | रोके जाने तक नए लॉग के लिए पोलिंग जारी रखें | |
| `--interval <seconds>` | नहीं | `--follow` सक्रिय होने पर सेकंड में पोलिंग अंतराल। जिस पोल में कोई नया लॉग न मिले, उसके बाद प्रतीक्षा दोगुनी हो जाती है, अधिकतम 30 सेकंड तक, और नए लॉग आने पर इसी अंतराल पर लौट आती है | `2` |

### `oneuptime completion`

`bash`, `zsh` या `fish` के लिए शेल कम्प्लीशन स्क्रिप्ट तैयार करती है।

```bash
oneuptime completion <shell>
```

| आर्ग्युमेंट | ज़रूरी | यह क्या है |
| --- | --- | --- |
| `<shell>` | हाँ | लक्ष्य शेल: `bash`, `zsh` या `fish` |

### `oneuptime version`

CLI का संस्करण प्रिंट करती है, जैसे `oneuptime --version` करता है।

```bash
oneuptime version
```

### `oneuptime help`

CLI की, या किसी कमांड की, सहायता दिखाती है।

```bash
oneuptime help [command]
```

## एनवायरनमेंट वेरिएबल

| वेरिएबल | यह क्या करता है |
| --- | --- |
| `ONEUPTIME_API_KEY` | API कुंजी, जब कोई `--api-key` फ़्लैग कुंजी न दे |
| `ONEUPTIME_URL` | आपके OneUptime का पता, जब कोई `--url` फ़्लैग पता न दे |
| `ONEUPTIME_TELEMETRY_INGESTION_KEY` | वह टेलीमेट्री इंजेशन कुंजी जिससे `oneuptime deploy`, `oneuptime dbt upload` और `oneuptime dsym upload` लिखती हैं, जब कोई `--ingestion-key` फ़्लैग कुंजी न दे |
| `NO_COLOR` | कोई भी मान देने पर रंग बंद करता है |

## फ़ाइलें

| फ़ाइल | इसमें क्या होता है |
| --- | --- |
| `~/.oneuptime/config.json` | सहेजे कॉन्टेक्स्ट, उनकी API कुंजियाँ, और मौजूदा कॉन्टेक्स्ट |

## एग्ज़िट कोड

| कोड | मतलब |
| --- | --- |
| `0` | काम हुआ |
| `1` | विफल हुआ: OneUptime ने अनुरोध अस्वीकार किया, या कमांड गलत थी |
| `2` | कोई उपयोग योग्य API कुंजी नहीं: नहीं मिली, अमान्य, या अपने प्लान से नीचे |
| `3` | नहीं मिला: OneUptime ने `404` जवाब दिया |

उदाहरणों के लिए [एग्ज़िट कोड](/docs/cli/scripting#एग्ज़िट-कोड) देखें।

## अगले कदम

:::cards
- [CLI अवलोकन](/docs/cli/index): CLI इंस्टॉल करें और अपनी पहली कमांड चलाएँ।
- [संसाधन संचालन](/docs/cli/resource-operations): हर संचालन के उदाहरण।
- [स्क्रिप्टिंग और CI/CD](/docs/cli/scripting): स्क्रिप्ट और पाइपलाइन में CLI।
:::
