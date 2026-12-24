# स्थानीय विकास

OneUptime पर काम करने के लिए उसे अपने कंप्यूटर पर सोर्स कोड से चलाएँ। डेवलपमेंट स्टैक आपके चेकआउट से हर सेवा बनाता है। कोई बदलाव देखने के लिए उस सेवा की इमेज फिर से बनाएँ जिसका वह बदलाव है।

इसके बजाय कोई जारी किया गया संस्करण चलाने के लिए [Docker Compose](/docs/installation/docker-compose) का उपयोग करें।

## डेवलपमेंट स्टैक कैसे काम करता है

`npm run dev` आपके चेकआउट को तैयार करता है, फिर `Scripts/Dev/docker-compose.dev.yml` में परिभाषित स्टैक शुरू करता है:

```mermaid title="npm run dev क्या करता है"
flowchart TB
    Dev["npm run dev"] --> Mode["config.env को डेवलपमेंट पर बदलना"]
    Mode --> Prep["टूल और Dockerfile तैयार करना"]
    Prep --> Build["जो इमेज नहीं हैं उन्हें बनाना"]
    Build --> Run["कंटेनर शुरू करना"]
    Src["आपका सोर्स कोड"] -.->|"कॉपी होता है"| Build
    Run --> Change["बदलाव के बाद उसकी इमेज फिर से बनाना"]
```

| चरण | क्या होता है |
| --- | --- |
| डेवलपमेंट पर बदलना | `config.env` में `ENVIRONMENT=development` सेट करता है। |
| तैयारी | आपका sudo पासवर्ड माँगता है, जो टूल नहीं हैं उन्हें इंस्टॉल करता है (Git, curl, Node.js, Docker, gomplate, ts-node), आपकी मौजूदा ब्रांच पर `git pull` चलाता है, `config.example.env` की नई सेटिंग्स `config.env` में जोड़ता है और हर `Dockerfile.tpl` से एक `Dockerfile` बनाता है। |
| बिल्ड | जिस सेवा की अभी कोई इमेज नहीं है, उसके लिए सोर्स से एक बनाता है। पहला बिल्ड कुछ समय लेता है। |
| चलाना | कंटेनर शुरू करता है। हर एक वही कोड चलाता है जिससे उसकी इमेज बनी थी। |
| बदलाव के बाद | कुछ भी अपने आप फिर से लोड नहीं होता: जिस सेवा को आपने बदला है, उसकी इमेज फिर से बनाएँ, जैसा [कोड पर काम करें](#कोड-पर-काम-करें) बताता है। |

जब रिपॉज़िटरी में `ee/` फ़ोल्डर होता है, तो App उससे Enterprise Edition लोड करता है। इसके बजाय Community Edition चलाने के लिए `config.env` में `ONEUPTIME_EDITION=community` सेट करें।

## शुरू करने से पहले

| आपको चाहिए | टिप्पणी |
| --- | --- |
| **Docker** | macOS और Windows पर Docker Desktop, या Linux पर Docker Compose v2 प्लगइन के साथ Docker Engine। |
| **Node.js 26 या नया, और npm** | वह संस्करण जो रिपॉज़िटरी का `package.json` माँगता है, और जिसे CI इस्तेमाल करता है। |
| **Git** | रिपॉज़िटरी क्लोन करने के लिए। |
| **sudo एक्सेस** | `npm run dev` कुछ भी इंस्टॉल करने से पहले आपका पासवर्ड माँगता है। |
| **खाली पोर्ट 80 और 443** | स्टैक `http://localhost` (पोर्ट 80) पर OneUptime देता है, और पोर्ट 443 पर HTTPS देता है। |

## डेवलपमेंट स्टैक शुरू करें

:::steps
### रिपॉज़िटरी क्लोन करें

```bash
git clone https://github.com/OneUptime/oneuptime.git
cd oneuptime
```

### config.env बनाएँ

```bash
cp config.example.env config.env
```

उदाहरण के मान डेवलपमेंट के लिए जैसे हैं वैसे ही काम करते हैं। आप उन्हें बदल सकते हैं, पर ज़रूरी नहीं है।

### स्टैक शुरू करें

```bash
npm run dev
```

यह आपका sudo पासवर्ड माँगता है, फिर इमेज बनाता है और कंटेनरों को बैकग्राउंड में शुरू करता है। App का शुरू होना `docker logs -f oneuptime-app-1` से देखें।

### OneUptime खोलें

App शुरू होते समय अपने लॉग में जो साइन-अप लिंक लिखता है, उसे उस पंक्ति पर खोजें जो `Create the admin account at` से शुरू होती है, उसे खोलें और साइन अप करें। पहला खाता केवल वही लिंक बना सकता है जिसमें `config.env` का सेटअप टोकन हो। पहला खाता मास्टर एडमिन बन जाता है, जो `http://localhost/admin` पर Admin Dashboard खोल सकता है।
:::

## कोड पर काम करें

कंटेनर वही कोड चलाते हैं जिससे उनकी इमेज बनी थीं, इसलिए फ़ाइल सहेजने से अभी कुछ नहीं बदलता। जिस इमेज का आपका बदलाव है उसे फिर से बनाएँ और उसका कंटेनर नए सिरे से शुरू करें:

| आपने बदला | कहाँ | कमांड |
| --- | --- | --- |
| सर्वर | `rust/`, `ee/Rust/` | `npm run build --services=app && npm run dev --services=app` |
| कोई डैशबोर्ड या स्थिति पृष्ठ | `packages/App/FeatureSet/`, `packages/Common/` | `npm run build --services=app && npm run dev --services=app` |
| यह दस्तावेज़ | `packages/App/FeatureSet/Docs/Content/` | `npm run build --services=app && npm run dev --services=app` |
| होम पेज | `packages/Home/` | `npm run build --services=home && npm run dev --services=home` |

किसी भी दूसरी सेवा को वही नाम दें जो `Scripts/Dev/docker-compose.dev.yml` में है, जैसे `probe-1`। सिर्फ़ `test-server` सहेजते ही बदलाव ले लेता है: उसका सोर्स कोड उसके कंटेनर में माउंट है।

पुल रिक्वेस्ट खोलने से पहले अपना बदलाव अपने कंप्यूटर पर, कंटेनरों के बाहर जाँचें। इसके लिए डिपेंडेंसी एक बार इंस्टॉल करें: रिपॉज़िटरी के रूट में `npm install` चलाएँ (ESLint के लिए), फिर `npm run install-modules` चलाएँ, जो हर पैकेज के `node_modules` हटाकर फिर से इंस्टॉल करता है और कुछ समय लेता है।

:::steps
### जो बदला उसे कंपाइल करें

हर बदले हुए पैकेज में कंपाइलर चलाएँ, उदाहरण के लिए App में:

```bash
cd packages/App
npm run compile
```

### सिर्फ़ अपनी फ़ाइलों को लिंट करें

रिपॉज़िटरी के रूट से उन फ़ाइलों को लिंट करें जो आपकी ब्रांच ने बदलीं, और जो ESLint ठीक कर सकता है उसे ठीक करें:

```bash
npm run fix-lint:changed
```

यह `origin/main` से अलग हर फ़ाइल लेता है, चाहे वह कमिट हुई हो या नहीं, और जिन TypeScript प्रोजेक्ट में वे फ़ाइलें हैं, उनमें से हर एक के लिए ESLint एक बार चलाता है: कई पैकेज की फ़ाइलों पर एक ही `npx eslint` की मेमोरी ख़त्म हो जाती है। दूसरी फ़ाइलों को इसी तरह लिंट करने के लिए उन्हें `--` के बाद दें:

```bash
node Scripts/Lint/LintByProject.js --fix -- packages/App/path/to/File.ts
```

`npm run lint` और `npm run fix-lint` से बचें: ये पूरी रिपॉज़िटरी को लिंट करते हैं।

### आपके बदलाव को कवर करने वाले टेस्ट चलाएँ

पैकेज में पूरी सूट के बजाय सिर्फ़ ज़रूरी टेस्ट फ़ाइलें चलाएँ:

```bash
cd packages/App
npx jest Tests/path/to/YourChange.test.ts
```
:::

### Rust सर्वर बनाएँ

सर्वर Rust में लिखा गया है: इसके crates `rust/` में हैं, और Enterprise Edition के `ee/Rust/` में। डेवलपमेंट स्टैक इसे आपके चेकआउट से एक Linux कंटेनर (`rust/Dockerfile.app`) में बनाता है, macOS पर भी।

कंटेनरों के बाहर `cargo` से इसे बनाने के लिए Linux का उपयोग करें। Debian या Ubuntu पर `build-essential`, `pkg-config` और `libssl-dev` इंस्टॉल करें, और rustup से Rust, जो संस्करण `rust/rust-toolchain.toml` से लेता है। macOS पर `cargo` को Linux VM या Linux कंटेनर में चलाएँ: macOS पर नेटिव `cargo build` अभी काम नहीं करता ([#14564](https://github.com/OneUptime/oneuptime/issues/14564))।

```bash
cd rust
cargo build -p oneuptime
```

### डेटाबेस माइग्रेशन

रिपॉज़िटरी में [Database migrations](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/Docs/migrations/README.md) बताता है कि माइग्रेशन कैसे लिखें और उससे पहले की रिलीज़ को चलते रहने के लिए क्या चाहिए। संक्षेप में:

| डेटाबेस | माइग्रेशन कैसे जोड़ें |
| --- | --- |
| PostgreSQL | `rust/` में `cargo run --bin oneuptime -- generate schema-unpack` चलाएँ और जो स्कीमा वह लिखता है उसे बदलें। उसे `generate schema-pack` से वापस लें, फिर `generate all` चलाएँ, दोनों उसी तरह। स्टेटमेंट `rust/crates/ou-db-pg/migrations/<timestamp>-<Name>.sql` में लिखें, और फ़ाइल को `rust/crates/ou-db-pg/src/release.rs` के `rust_schema_migrations()` में सूचीबद्ध करें: वहाँ सूचीबद्ध होने तक यह नहीं चलता। |
| ClickHouse | मौजूदा प्रविष्टियों की तरह `rust/crates/ou-db-ch/src/schema.rs` के `BUILTIN_CLICKHOUSE_MIGRATIONS` में एक प्रविष्टि जोड़ें। |

## संदर्भ

### कमांड

इन्हें रिपॉज़िटरी के रूट से चलाएँ।

| काम | कमांड |
| --- | --- |
| स्टैक शुरू करना, या `config.env` के बदलाव लागू करना | `npm run dev` |
| किसी एक सेवा, जैसे `app`, का बदलाव देखना | `npm run build --services=app && npm run dev --services=app` |
| डिपेंडेंसी बदलने के बाद हर इमेज फिर से बनाना | `npm run build`, फिर `npm run dev` |
| इमेज शुरू से फिर से बनाना | `npm run force-build-dev`, फिर `npm run dev` |
| चल रहे कंटेनरों की सूची देखना | `docker ps` |
| किसी एक सेवा के लॉग देखते रहना | `docker logs -f oneuptime-app-1` |
| स्टैक रोकना और उसके कंटेनर हटाना | `npm run down` |

`npm run down` आपका डेटा रखता है: PostgreSQL और ClickHouse के वॉल्यूम बने रहते हैं।

### पोर्ट

डेवलपमेंट स्टैक डेटा स्टोर प्रकाशित करता है, ताकि आप अपने टूल से उनसे जुड़ सकें। पासवर्ड `config.env` में हैं।

| सेवा | पता | साइन इन |
| --- | --- | --- |
| OneUptime | `http://localhost` | आपका बनाया हुआ खाता |
| PostgreSQL | `localhost:5400` | उपयोगकर्ता `postgres`, डेटाबेस `oneuptimedb`, पासवर्ड `DATABASE_PASSWORD` |
| ClickHouse | `localhost:8189` (HTTP), `localhost:9034` (नेटिव) | उपयोगकर्ता `default`, डेटाबेस `oneuptime`, पासवर्ड `CLICKHOUSE_PASSWORD` |
| Valkey | `localhost:6310` | पासवर्ड `VALKEY_PASSWORD` |

## समस्या निवारण

:::details npm run dev git pull पर रुक जाता है
`npm run dev` बिल्ड से पहले आपकी मौजूदा ब्रांच पर `git pull` चलाता है। जिस ब्रांच का अपस्ट्रीम नहीं है, या जब pull आपके बिना कमिट किए बदलावों को मिटा देगा, तब Git मना कर देता है। ब्रांच का अपस्ट्रीम सेट करें (उदाहरण के लिए उसे `git push -u origin <branch>` से पुश करके), या अपना काम कमिट करें, फिर `npm run dev` दोबारा चलाएँ।
:::

:::details npm run dev कोई टूल इंस्टॉल करते समय रुक जाता है
वह टूल खुद इंस्टॉल करें, उदाहरण के लिए gomplate या ts-node, और `npm run dev` दोबारा चलाएँ: यह पहले से इंस्टॉल हर टूल को छोड़ देता है।
:::

:::details डिपेंडेंसी बदलने के बाद कोई सेवा विफल हो जाती है
इमेज में अब भी पुरानी डिपेंडेंसी हैं। उन्हें `npm run build` से फिर से बनाएँ, फिर `npm run dev` से स्टैक दोबारा शुरू करें। अगर इतना काफ़ी न हो, तो `npm run force-build-dev` से शुरू से बनाएँ।
:::

:::details पोर्ट 80 या 443 पहले से उपयोग में है
आपके कंप्यूटर का कोई दूसरा प्रोग्राम, अक्सर कोई स्थानीय वेब सर्वर, उस पोर्ट को पकड़े हुए है। उसे रोकें, फिर `npm run dev` दोबारा चलाएँ।
:::

## अगले कदम

:::cards
- [स्व-होस्टेड आर्किटेक्चर](/docs/self-hosted/architecture): अभी शुरू की गई सेवाएँ आपस में कैसे जुड़ती हैं।
- [Docker Compose](/docs/installation/docker-compose): किसी सर्वर पर जारी किया गया संस्करण चलाएँ।
- [API संदर्भ](/docs/api-reference/api-reference): अपने स्थानीय इंस्टेंस का API कॉल करें।
:::
