# सिंथेटिक मॉनिटर

सिंथेटिक मॉनिटर आपकी लिखी Playwright स्क्रिप्ट से, तय शेड्यूल पर, एक असली ब्राउज़र में आपका वेब ऐप चलाता है: यह पेज खोलता है, फ़ॉर्म भरता है और एक उपयोगकर्ता यात्रा पर क्लिक करते हुए आगे बढ़ता है, और यात्रा विफल होने पर विफल होता है। इसका उपयोग उन खराबियों को पकड़ने के लिए करें जो uptime जाँच नहीं देख सकती — ऐसा लॉगिन जो अब काम नहीं करता, ऐसा checkout बटन जो कुछ नहीं करता, ऐसा डैशबोर्ड जो कभी लोड होना पूरा नहीं करता।

:::cards
- [मॉनिटर बनाएं](#सिंथेटिक-मॉनिटर-बनाएं): स्क्रिप्ट लिखें, ब्राउज़र और स्क्रीन आकार चुनें।
- [स्क्रिप्ट लिखें](#स्क्रिप्ट-लिखें): शुरुआत के लिए चलने लायक साइन-इन यात्रा।
- [स्क्रीनशॉट](#स्क्रीनशॉट): देखें कि रन विफल होने पर पेज कैसा दिख रहा था।
- [स्क्रिप्ट क्या उपयोग कर सकती है](#स्क्रिप्ट-में-उपलब्ध-मॉड्यूल): Playwright, HTTP, crypto और मेट्रिक्स।
:::

## यह कैसे काम करता है

हर जाँच पर एक प्रोब आपकी चुनी हर ब्राउज़र और स्क्रीन आकार के लिए आपकी स्क्रिप्ट एक-एक बार, एक के बाद एक चलाता है। हर रन एक नए ब्राउज़र कॉन्टेक्स्ट (browser context) में शुरू होता है जिसमें पिछले रन की कोई cookies या storage नहीं होती; स्क्रिप्ट अपना पेज चलाती है, स्क्रीनशॉट लेती है, और एक परिणाम लौटाती है या त्रुटि फेंकती है। प्रोब हर रन की रिपोर्ट करता है, और OneUptime उन पर आपके मानदंडों का मूल्यांकन करता है।

```mermaid title="सिंथेटिक मॉनिटर की एक जाँच"
sequenceDiagram
    participant O as OneUptime
    participant P as प्रोब
    participant B as ब्राउज़र
    participant A as आपका वेब ऐप
    O->>P: सीक्रेट भरी<br/>हुई स्क्रिप्ट
    loop हर ब्राउज़र और<br/>स्क्रीन आकार
        P->>B: स्क्रिप्ट चलाएँ
        B->>A: पेज लोड,<br/>क्लिक, टाइप
        A-->>B: पेज
        B-->>P: परिणाम,<br/>स्क्रीनशॉट, लॉग
    end
    P->>O: हर रन का<br/>एक response
    O->>O: मानदंडों का<br/>मूल्यांकन
```

| स्क्रीन प्रकार | Viewport |
| --- | --- |
| Mobile | 360 × 640 |
| Tablet | 1024 × 768 |
| Desktop | 1920 × 1080 |

ब्राउज़र Chromium और Firefox हैं।

## शुरू करने से पहले

- एक **प्रोब** जो आपके वेब ऐप तक पहुँच सके। अपने नेटवर्क के अंदर के ऐप के लिए ऐसे [कस्टम प्रोब](/docs/probe/custom-probe) का उपयोग करें जिसकी निजी नेटवर्क सेटिंग चालू हो: सिंथेटिक मॉनिटर का ब्राउज़र और उसके HTTP अनुरोध निजी पतों तक केवल उसी प्रोब पर पहुँचते हैं जिसके ऑपरेटर ने उन्हें अनुमति दी है, और लूपबैक, लिंक-लोकल या क्लाउड मेटाडेटा पतों तक कभी नहीं। प्रोब की Docker image में Chromium और Firefox शामिल हैं; Docker के बाहर चलने वाले प्रोब पर इन्हें इंस्टॉल करना होगा।
- यात्रा को जिन पासवर्ड या टोकन की ज़रूरत है, वे सब [मॉनिटर सीक्रेट](/docs/monitor/monitor-secrets) के रूप में सहेजे हुए हों।

## सिंथेटिक मॉनिटर बनाएं

:::steps
### नया मॉनिटर शुरू करें

**मॉनिटर** पर जाएँ और **मॉनिटर बनाएं** पर क्लिक करें। **मॉनिटर प्रकार** में **और मॉनिटर प्रकार** पर क्लिक करें और **सिंथेटिक निगरानी** के अंतर्गत **सिंथेटिक मॉनिटर** चुनें, या खोज बॉक्स में `playwright` टाइप करें। एक **नाम** दर्ज करें, फिर **अगला** पर क्लिक करें।

### स्क्रिप्ट जोड़ें

अपनी स्क्रिप्ट **Playwright Code** editor में लिखें। [नीचे दिए गए उदाहरण](#स्क्रिप्ट-लिखें) से शुरू करें।

### ब्राउज़र और स्क्रीन आकार चुनें

नया मॉनिटर **ब्राउज़र प्रकार** में **Chromium** और **स्क्रीन प्रकार** में **डेस्कटॉप** के साथ शुरू होता है; और जगह चलाने के लिए और चुनें। स्क्रिप्ट हर संयोजन के लिए एक बार चलती है, इसलिए दो ब्राउज़र और तीन आकार का मतलब है हर जाँच में छह रन, और हर एक में से कम से कम एक चुनना ज़रूरी है। **और फ़ील्ड** में **त्रुटि पर पुनः प्रयास गणना** किसी विफल रन को 5 बार तक फिर से चलाती है।

### परीक्षण करें

स्क्रिप्ट को एक प्रोब से एक बार चलाने के लिए **मॉनिटर का परीक्षण करें** पर क्लिक करें, और हर रन का परिणाम, लॉग और स्क्रीनशॉट जाँचें।

### मानदंडों की समीक्षा करें

मॉनिटर दो मानदंडों के साथ शुरू होता है: कोई रन विफल होने पर वह ऑफ़लाइन हो जाता है और एक घटना घोषित करता है, और कोई रन विफल न होने पर ऑनलाइन रहता है। इन्हें बदलें या अपने मानदंड जोड़ें — देखें [मानदंड](#मानदंड) — फिर **अगला** पर क्लिक करें।

### प्रोब चुनें और बनाएं

**प्रोब** और एक **निगरानी अंतराल** चुनें — सिंथेटिक मॉनिटर के लिए 5 मिनट या उससे लंबे अंतराल मिलते हैं — फिर **मॉनिटर बनाएं** पर क्लिक करें।
:::

## स्क्रिप्ट लिखें

स्क्रिप्ट एक `async` फ़ंक्शन की body है। `page` एक Playwright-संगत पेज है जो पहले से खुला है; उसे चलाएँ, `return` से परिणाम लौटाएँ, और रन को विफल करने के लिए `throw` करें (या किसी Playwright कॉल का समय समाप्त होने दें)। यह उदाहरण साइन इन करता है और जाँचता है कि डैशबोर्ड लोड होता है:

```javascript title="Synthetic monitor script"
await page.goto("https://app.example.com/login");
screenshots["login-page"] = await page.screenshot();

await page.fill("#email", "monitoring@example.com");
await page.fill("#password", "{{monitorSecrets.AppPassword}}");
await page.click("button[type=submit]");

// Fails the run if the dashboard does not appear within 10 seconds.
await page.waitForSelector(".dashboard", { timeout: 10000 });
screenshots["dashboard"] = await page.screenshot();

console.log(`Signed in on ${browserType}, ${screenSizeType}`);

return {
  data: { title: await page.title() },
};
```

| इसके लिए | यह करें | OneUptime क्या दर्ज करता है |
| --- | --- | --- |
| परिणाम रिपोर्ट करना | `return { data: ... }` | रन का **परिणाम**। केवल `data` रखा जाता है। |
| रन विफल करना | `throw new Error("...")`, या किसी प्रतीक्षा का समय समाप्त होने दें | रन की **स्क्रिप्ट त्रुटि**। |
| सबूत रखना | `screenshots["name"] = await page.screenshot()` | एक स्क्रीनशॉट, जो रन विफल होने पर भी रखा जाता है। |
| निशान छोड़ना | `console.log(...)` | रन के लॉग संदेश। |

रन देखने के लिए मॉनिटर का **अवलोकन** खोलें: **मॉनिटर सारांश** कार्ड में हर ब्राउज़र और स्क्रीन आकार के लिए एक खंड है, और **अधिक विवरण दिखाएं** हर रन के स्क्रीनशॉट दिखाता है।

### Playwright का उपयोग

हम उपयोगकर्ता की गतिविधियों की नकल करने के लिए Playwright का उपयोग करते हैं। `page` मान इस निष्पादन के लिए बनाए गए पेज का एक सुरक्षित, Playwright-संगत facade है। आम `Page`, `Locator`, `Frame`, `ElementHandle`, `JSHandle`, `Request`, `Response`, keyboard, mouse और browser-context methods उपलब्ध हैं। इसमें navigation, locators, clicks, फ़ॉर्म इनपुट, पेज पर मूल्यांकन, popups, अतिरिक्त पेज, response की जाँच और स्क्रीनशॉट शामिल हैं। आप `page.context()` से इस निष्पादन के browser context तक पहुँच सकते हैं, उदाहरण के लिए नया पेज खोलने या popup संभालने के लिए।

सिंथेटिक स्क्रिप्ट प्रोब की Node.js process में नहीं चलतीं। मान runtime सीमा को कॉपी किए गए डेटा या निष्पादन से बंधी अपारदर्शी क्षमताओं के रूप में पार करते हैं, इसलिए कुछ Playwright APIs अलग तरह से काम करती हैं या बिल्कुल नहीं करतीं:

| उपलब्ध नहीं | इसके बजाय यह उपयोग करें |
| --- | --- |
| ब्राउज़र launch या connection methods, CDP sessions, request routing, exposed bindings, Playwright के private fields, और कोई भी option जो होस्ट फ़ाइल सिस्टम पथ पढ़ता या लिखता है। इसलिए `page.context().browser()` उपलब्ध नहीं है। | वह पेज और browser context जो आपको दिया गया है। |
| Event listeners (`page.on(...)`, `page.once(...)`) — इन्हें कॉल करने पर स्पष्ट त्रुटि के साथ विफलता होती है। | dialogs और popups के लिए `page.waitForEvent(...)`, या string या regular-expression matchers के साथ response और request की प्रतीक्षा। |
| event, request, response और URL wait methods के लिए function predicates। | String या regular-expression matchers, locators, या स्पष्ट polling। |
| Synchronous frame accessors (`page.frames()`, `page.mainFrame()`, `page.frame(...)`)। | iframes के लिए `page.frameLocator(...)`। |
| `page.request.*` | HTTP अनुरोधों के लिए global `axios`। |
| पूरे पेज के स्क्रीनशॉट और PDF output। | Viewport स्क्रीनशॉट, जो नीचे बताए गए विफलता-सबूत वाले व्यवहार को बनाए रखते हैं। |

`page.waitForNavigation(...)`, `page.setDefaultTimeout(...)` और `page.setDefaultNavigationTimeout(...)` समर्थित हैं। `page.waitForEvent(...)` `dialog`, `domcontentloaded`, `load`, `popup`, `request`, `requestfailed`, `requestfinished` और `response` की प्रतीक्षा करता है। `page.evaluate()` जैसी methods को दिए गए evaluation functions निगरानी वाले ब्राउज़र पेज में चलते हैं, प्रोब process में कभी नहीं। हर निष्पादन अधिकतम आठ पेज उपयोग कर सकता है।

ब्राउज़र अनुमतियाँ geolocation और notifications तक सीमित हैं। Clipboard, camera, microphone, MIDI, local-font और अन्य होस्ट-डिवाइस अनुमतियाँ मॉनिटर स्क्रिप्ट के लिए उपलब्ध नहीं हैं।

### स्क्रिप्ट क्या लौटाती है

स्क्रिप्ट से लौटाया गया डेटा संग्रहीत होने से पहले JSON में serialize होता है: सादे objects और arrays में `NaN` और `Infinity` `null` बन जाते हैं, `undefined` properties और functions हटा दिए जाते हैं, और `Date` objects ISO strings बन जाते हैं — ठीक वैसे ही जैसे `JSON.stringify` इन्हें संभालता है। Class instances और दूसरे गैर-सादे objects पूरी तरह हटा दिए जाते हैं। `BigInt` एक string बन जाता है। जो परिणाम circular हो, 30 स्तरों से ज़्यादा nested हो, या 5 MB से बड़ा हो, वह इसके बजाय रन को विफल कर देता है।

### लौटाए गए डेटा पर अलर्ट

स्क्रिप्ट `data` के रूप में जो भी लौटाती है, वह मॉनिटर का **परिणाम मान** है, जिसकी तुलना कोई मानदंड कर सकता है। जब `data` एक object या array हो, तो उसके एक field की तुलना करने के लिए परिणाम मान फ़िल्टर पर **फ़ील्ड पथ (वैकल्पिक)** भरें — उदाहरण के लिए `status`, `timings.loadTime` या `errors[0].message`। फ़िल्टर की जाँच उस हर ब्राउज़र और स्क्रीन आकार के डेटा पर होती है जिस पर मॉनिटर चलता है, और उनमें से कोई भी मेल खाए तो फ़िल्टर मेल खाता है। पथ और शर्तें कैसे काम करती हैं, इसके लिए देखें [लौटाए गए डेटा पर अलर्ट](/docs/monitor/custom-code-monitor#लौटाए-गए-डेटा-पर-अलर्ट)।

## स्क्रीनशॉट

स्क्रिप्ट के संदर्भ में एक पहले से घोषित `screenshots` object उपलब्ध है। स्क्रिप्ट में किसी भी समय उसमें स्क्रीनशॉट रखें — ये स्क्रीनशॉट **स्क्रिप्ट के त्रुटि फेंकने पर भी** सहेजे जाते हैं (assertion विफलताएँ, timeouts या अनपेक्षित त्रुटियाँ भी शामिल हैं), ताकि आप ठीक-ठीक देख सकें कि रन विफल होने पर पेज कैसा दिख रहा था। सहेजे गए स्क्रीनशॉट OneUptime Dashboard में उस खास मॉनिटर रन के लिए दिखते हैं।

```javascript
// Capture screenshots via the `screenshots` side-channel — they are preserved on both success and failure.

await page.goto("https://app.example.com/login");
screenshots["login-page"] = await page.screenshot();

await page.fill("#email", "user@example.com");
await page.fill("#password", "wrong");
await page.click("button[type=submit]");

// If the next assertion throws, the `login-page` screenshot above is still captured.
await page.waitForSelector(".dashboard", { timeout: 5000 });

screenshots["dashboard"] = await page.screenshot();

return {
  data: "Login succeeded",
};
```

एक रन अधिकतम 20 स्क्रीनशॉट रखता है, हर एक अधिकतम 10 MB और कुल 50 MB। किसी विफल रन से खुलने वाली घटना या अलर्ट में भी — उसके पेज पर और उसके बारे में भेजे गए ईमेल में — स्क्रीनशॉट दिखाया जा सकता है, बस उसे मॉनिटर के घटना या अलर्ट विवरण में रखें। देखें [स्क्रीनशॉट दिखाना](/docs/monitor/incident-alert-templating#स्क्रीनशॉट-दिखाना)।

जब किसी रन का समय समाप्त हो जाता है, तो प्रोब स्क्रिप्ट के अब भी खुले हर पेज का स्क्रीनशॉट भी लेता है, ताकि आप देख सकें कि वह कहाँ रुका। पहले पेज के स्क्रीनशॉट का नाम `timed-out-page` है, और बाकी पेजों के, उनके खुलने के क्रम में, `timed-out-page-2`, `timed-out-page-3` और इसी तरह आगे। मॉनिटर का सारांश इन्हें “स्क्रिप्ट का टाइमआउट होने के समय का पेज” और “स्क्रिप्ट का टाइमआउट होने के समय का पेज 2” के रूप में दिखाता है, और किसी घटना या अलर्ट का विवरण इन्हें किसी भी दूसरे स्क्रीनशॉट की तरह दिखा सकता है। ये ऊपर की सीमाओं में गिने जाते हैं, स्क्रिप्ट के अपने स्क्रीनशॉट के बाद।

एक जाँच अपने सभी रन में मिलाकर अधिकतम 8 MiB के स्क्रीनशॉट रखती है, ताकि उसका परिणाम OneUptime तक पहुँचे: हर रन को उससे पहले के रन जितना छोड़ गए, उसमें से बराबर हिस्सा मिलता है, और वह अपने सबसे नए स्क्रीनशॉट रखता है जो उसमें समा जाएँ। जो रन कुछ स्क्रीनशॉट छोड़ देता है, वह अपने लॉग में उनके नाम बताता है।

किसी जांच के स्क्रीनशॉट मॉनिटर के अपने लॉग में रखे जाते हैं, किसी घटना या अलर्ट के लॉग में या किसी मॉनिटर के स्थिति परिवर्तनों में नहीं: वे जांच का बाकी हिस्सा रखते हैं, और हर वह रन जिसके स्क्रीनशॉट छोड़ दिए गए, यह बताता है (`areScreenshotsOmitted`)। वहां पहले से रखे गए स्क्रीनशॉट अपग्रेड के बाद हर घंटे चलने वाला एक जॉब थोड़ा-थोड़ा करके तब तक हटाता है, जब तक कोई बाकी न रहे।

> [!NOTE]
> सेल्फ़-होस्टेड इंस्टॉलेशन पर PostgreSQL हटाए गए स्क्रीनशॉट से खाली हुई जगह को दोबारा इस्तेमाल करता है, लेकिन उसे डिस्क को वापस नहीं देता। उनके हट जाने के बाद डेटाबेस छोटा करने के लिए, किसी रखरखाव विंडो में सबसे बड़ी तालिकाओं पर `VACUUM FULL` चलाएं, क्योंकि यह हर तालिका को फिर से लिखते समय लॉक कर देता है, या `pg_repack` इस्तेमाल करें, जो ऐसा नहीं करता।

:::details स्क्रीनशॉट लौटाना (पुराना तरीका)
पिछली संगतता के लिए आप स्क्रीनशॉट को return value के हिस्से के रूप में भी स्क्रिप्ट से लौटा सकते हैं। इस तरह लौटाए गए स्क्रीनशॉट **केवल** तब सहेजे जाते हैं जब स्क्रिप्ट सामान्य रूप से पूरी होती है — स्क्रिप्ट के त्रुटि फेंकने या उसका समय समाप्त होने पर वे खो जाते हैं। विफलताओं का सबूत चाहिए तो ऊपर वाले side-channel तरीके को प्राथमिकता दें।

```javascript
// Legacy pattern — screenshots only captured on successful return.
const screenshots = {};
screenshots["screenshot-name"] = await page.screenshot();

return {
  data: "Hello World",
  screenshots: screenshots,
};
```
:::

## मॉनिटर सीक्रेट का उपयोग

स्क्रिप्ट में कहीं भी किसी सीक्रेट को `{{monitorSecrets.NAME}}` के रूप में संदर्भित करें। स्क्रिप्ट के प्रोब तक पहुँचने से पहले OneUptime इस संदर्भ को सीक्रेट के मान से, सादे टेक्स्ट के रूप में, बदल देता है। इसलिए किसी सीक्रेट को string के रूप में इस्तेमाल करने के लिए उसे उद्धरण चिह्नों में रखें, और number या boolean के रूप में इस्तेमाल करने के लिए बिना उद्धरण चिह्नों के छोड़ें:

```javascript
// Used as a string: wrap it in quotes.
const password = "{{monitorSecrets.AppPassword}}";

// Used as a number or a boolean: leave it bare.
const retryLimit = {{monitorSecrets.RetryLimit}};
const verbose = {{monitorSecrets.Verbose}};
```

सीक्रेट बनाने और यह चुनने के लिए कि कौन से मॉनिटर उसका उपयोग कर सकते हैं, देखें [मॉनिटर रहस्य](/docs/monitor/monitor-secrets)।

वन-टाइम कोड सीक्रेट में कोई मान नहीं, बल्कि साइट की दो-कारक सेटअप कुंजी होती है। उसका `{{monitorSecrets.NAME}}` उस पल का कोड होता है जब स्क्रिप्ट शुरू होती है, और `await oneuptime.getTotpCode("NAME")` स्क्रिप्ट के माँगने पर नया कोड बनाता है, जो ऐसे साइन इन के लिए ठीक है जो कुछ पेज बाद कोड वाले चरण तक पहुँचता है। देखें [वन-टाइम कोड से साइन इन करना](/docs/monitor/monitor-secrets#वन-टाइम-कोड-से-साइन-इन-करना)।

## कस्टम मेट्रिक्स

आप `oneuptime.captureMetric()` फ़ंक्शन से अपनी स्क्रिप्ट में कस्टम मेट्रिक्स दर्ज कर सकते हैं। ये मेट्रिक्स OneUptime में संग्रहीत होते हैं और Metric Explorer से डैशबोर्ड पर चार्ट के रूप में दिखाए जा सकते हैं।

```javascript
oneuptime.captureMetric(name, value, attributes);
```

| पैरामीटर | प्रकार | विवरण |
| --- | --- | --- |
| `name` | string, आवश्यक | मेट्रिक का नाम (जैसे `"dashboard.load.time"`)। यह अपने आप `custom.monitor.` उपसर्ग के साथ संग्रहीत होता है। |
| `value` | number, आवश्यक | मेट्रिक का संख्यात्मक मान। |
| `attributes` | object, वैकल्पिक | अतिरिक्त संदर्भ के लिए key-value जोड़े। |

### उदाहरण

```javascript
await page.goto("https://app.example.com");

const startTime = Date.now();
await page.waitForSelector("#dashboard-loaded");
const loadTime = Date.now() - startTime;

// Capture page load time, tagged with this run's browser and screen size
oneuptime.captureMetric("dashboard.load.time", loadTime, {
  page: "dashboard",
  browser: browserType,
  screen: screenSizeType,
});

screenshots["dashboard"] = await page.screenshot();

return {
  data: { loadTime },
};
```

दर्ज होने के बाद ये मेट्रिक्स Metric Explorer में `custom.monitor.dashboard.load.time` जैसे नामों के साथ दिखते हैं, और मॉनिटर के **मेट्रिक्स** पेज पर **कस्टम मेट्रिक** के अंतर्गत भी। OneUptime हर डेटा पॉइंट में मॉनिटर और प्रोब जोड़ता है; ब्राउज़र या स्क्रीन आकार से फ़िल्टर करने के लिए उन्हें attributes के रूप में दें, जैसा उदाहरण करता है।

एक रन अधिकतम 100 मेट्रिक्स दर्ज कर सकता है, केवल संख्यात्मक मानों के साथ, और OneUptime अपने सभी रन मिलाकर प्रति जाँच अधिकतम 100 रखता है। कस्टम कोड मॉनिटर की तरह, कुछ attribute नाम [आरक्षित](/docs/monitor/custom-code-monitor#आरक्षित-attribute-keys) हैं और स्क्रिप्ट के सेट करने पर हटा दिए जाते हैं।

## मानदंड

| फ़िल्टर प्रकार | यह क्या जाँचता है |
| --- | --- |
| **त्रुटि** | किसी रन द्वारा फेंकी गई त्रुटि, अगर कोई हो। |
| **परिणाम मान** | किसी रन द्वारा लौटाया गया `data`। |
| **निष्पादन समय (ms में)** | किसी रन में कितना समय लगा। |
| **ब्राउज़र प्रकार** | किसी रन का ब्राउज़र: **बराबर है** या **बराबर नहीं है**। |
| **स्क्रीन आकार** | किसी रन का स्क्रीन आकार: **बराबर है** या **बराबर नहीं है**। |

हर फ़िल्टर की जाँच हर रन पर होती है, और कोई एक रन मेल खाए तो फ़िल्टर मेल खाता है। फ़िल्टर अलग-अलग जाँचे जाते हैं, रन दर रन नहीं: **त्रुटि** खाली नहीं है के साथ **ब्राउज़र प्रकार** बराबर है `Firefox` तब मेल खाता है जब कोई भी रन विफल हुआ और किसी रन ने Firefox का उपयोग किया — केवल तब नहीं जब Firefox वाला रन विफल हुआ। किसी एक ब्राउज़र पर अलग से नज़र रखनी हो, तो उसे अपना अलग मॉनिटर दें।

घटना और अलर्ट टेम्पलेट में हर रन `{{syntheticResponses}}` में है: देखें [घटना और अलर्ट टेम्पलेट](/docs/monitor/incident-alert-templating#सिंथेटिक-मॉनिटर)।

## स्क्रिप्ट में उपलब्ध मॉड्यूल

| नाम | यह क्या है |
| --- | --- |
| `page` | ब्राउज़र से बातचीत के लिए एक सुरक्षित Playwright-संगत facade। पेज बनाने या popups संभालने के लिए आप `page.context()` से इस निष्पादन के browser context तक पहुँच सकते हैं, लेकिन browser launch/connect, CDP, routing, bindings, private fields और होस्ट-पथ options उपलब्ध नहीं हैं। |
| `screenshots` | पहले से घोषित एक object, जिसमें आप स्क्रीनशॉट रखते हैं (जैसे `screenshots['login-page'] = await page.screenshot()`)। यहाँ रखे गए स्क्रीनशॉट स्क्रिप्ट के बाद में त्रुटि फेंकने पर भी सहेजे जाते हैं। |
| `browserType` | इस रन का ब्राउज़र: `Chromium` या `Firefox`। |
| `screenSizeType` | इस रन का स्क्रीन आकार: `Mobile`, `Tablet` या `Desktop`। |
| `axios` | Promise पर आधारित HTTP क्लाइंट जो callable Axios के साथ `request`, `get`, `head`, `options`, `post`, `put`, `patch`, `delete` और `create` का समर्थन करता है। अनुरोध body अधिकतम 1 MB और response अधिकतम 5 MB हो सकता है; यह 5 redirects तक का पालन करता है और अधिकतम 30 सेकंड बाद timeout होता है। कस्टम transports, adapters, sockets, agents और proxy overrides उपलब्ध नहीं हैं। |
| `crypto` | SHA-256 hashes, HMAC-SHA-256, `randomBytes`, `randomInt` और `randomUUID` का browser-worker implementation। |
| `console` | `console.log`, `info`, `warn` और `error`। संदेश हर रन के साथ रखे जाते हैं। |
| `oneuptime.captureMetric` | एक कस्टम मेट्रिक दर्ज करता है। देखें [कस्टम मेट्रिक्स](#कस्टम-मेट्रिक्स)। |
| `oneuptime.getTotpCode` | वन-टाइम कोड सीक्रेट का वर्तमान कोड बनाता है: `await oneuptime.getTotpCode("NAME")`। देखें [मॉनिटर सीक्रेट का उपयोग](#मॉनिटर-सीक्रेट-का-उपयोग)। |
| `http` | एक buffered, केवल-client compatibility facade जो `request`, `get` और `Agent` का समर्थन करता है। |
| `https` | केवल-client `http` facade का HTTPS रूप। |
| `Buffer`, `setTimeout`, `setInterval` | और उनके `clear` functions। |

स्क्रिप्ट Node.js में नहीं, एक browser worker में चलती है, और अपने नेटवर्क कनेक्शन नहीं खोल सकती: `fetch`, `XMLHttpRequest` और `WebSocket` blocked हैं। HTTP अनुरोधों के लिए `axios` का उपयोग करें। ब्राउज़र जो कुछ भी लोड करता है और स्क्रिप्ट का हर HTTP अनुरोध प्रोब से होकर जाता है, जो उन पर अपनी निजी नेटवर्क नीति लागू करता है, वही नीति जो API और वेबसाइट मॉनिटर पर लागू होती है। जिस नेविगेशन को वह अस्वीकार करता है, वह कारण को स्क्रिप्ट की त्रुटि बनाकर विफल होता है, और रन के लॉग में उस अस्वीकृति का नाम आता है।

## सीमाएँ

| सीमा | डिफ़ॉल्ट | प्रोब सेटिंग |
| --- | --- | --- |
| स्क्रिप्ट timeout | 60 सेकंड। Timeout हुए workers और ब्राउज़र की सभी child processes समाप्त कर दी जाती हैं। | `PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS` |
| पूरी जाँच, अपने सभी रन और दोबारा कोशिशों के साथ | 15 मिनट। इससे ज़्यादा समय लेने वाली जाँच विफल होती है। विफल रन तभी तक दोहराया जाता है जब तक बाकी रन के लिए समय बचा हो। | `PROBE_MONITOR_CHECK_TIMEOUT_IN_MS` |
| एक रन के पूरे process tree की मेमोरी | 1.5 GiB | `PROBE_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES` |
| लिखने योग्य ब्राउज़र storage | 256 MiB | `PROBE_SYNTHETIC_MONITOR_MAX_DISK_BYTES` |
| एक जाँच अपने सभी ब्राउज़रों और स्क्रीन आकारों में मिलाकर जितने स्क्रीनशॉट रखती है | 8 MiB, अधिकतम 24 MiB | `PROBE_SYNTHETIC_MONITOR_MAX_SCREENSHOT_BYTES_PER_CHECK` |
| एक प्रोब पर एक साथ चलने वाले रन | 4 | `PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY` |
| प्रति निष्पादन पेज | 8 | — |

मेमोरी या storage सीमा पार होने पर वह निष्पादन समाप्त हो जाता है और उसकी अस्थायी profile हटा दी जाती है। प्रोब सेटिंग्स self-hosted प्रोब पर लागू होती हैं; Helm chart हर प्रोब के लिए यही मान सेट करता है (उदाहरण के लिए `syntheticMonitorScriptTimeoutInMs`)।

ब्राउज़र प्रोब के साथ वाले एक कंटेनर, `browser-runner`, में चलते हैं। उस कंटेनर की मेमोरी सीमा होने पर वह एक रन की मेमोरी और एक साथ चलने वाले रन को उस सीमा के अनुसार तय करता है, हर एक को तब जब उसकी सेटिंग खाली हो: वह 384 MiB अपने लिए रखता है, एक रन बाकी में से 1.5 GiB तक ले सकता है, और जितने रन समा सकें उतने एक साथ चलते हैं, 4 तक। 2 GiB सीमा पर वह एक बार में एक रन चलाता है, और 7 GiB पर चार। शुरू होते समय वह लॉग करता है कि उसने क्या चुना, और चेतावनी देता है जब किसी रन को 1 GiB से कम मिलता है, क्योंकि एक ब्राउज़र आमतौर पर 600 से 900 MiB लेता है, या जब आपके सेट किए गए मान सीमा से बची मेमोरी से ज़्यादा माँगते हैं।

ब्राउज़र `oneuptime/browser-runner` Docker image के अंदर आते हैं, इसलिए वह image अपडेट करने पर self-hosted प्रोब को नए ब्राउज़र मिल जाते हैं।

Docker Compose, the Helm chart and the probe's install script start a browser runner beside the probe. A probe you run another way needs one of its own: see [Run synthetic monitors](/docs/probe/custom-probe#run-synthetic-monitors). On a probe you run yourself, set the limits above on both containers.

## समस्या निवारण

:::details रन विफल होता है, लेकिन कारण समझ नहीं आता
हर जोखिम वाले कदम से पहले `screenshots` object में स्क्रीनशॉट रखें। रन विफल होने पर भी वे रखे जाते हैं, और दिखाते हैं कि उस समय पेज कैसा दिख रहा था।
:::

:::details `page.on(...)` त्रुटि फेंकता है
Event listeners isolation सीमा पार नहीं कर सकते। dialogs और popups के लिए `page.waitForEvent(...)` का उपयोग करें, या string या regular-expression matcher के साथ response या request की प्रतीक्षा करें।
:::

:::details रन का समय समाप्त हो जाता है
मॉनिटर के सारांश में **अधिक विवरण दिखाएं** “स्क्रिप्ट का टाइमआउट होने के समय का पेज” दिखाता है: वह पेज जिस पर स्क्रिप्ट था जब उसका समय खत्म हुआ। रन को उसी धीमे कदम पर स्पष्ट त्रुटि के साथ विफल करने के लिए, `page.waitForSelector(...)` और स्क्रिप्ट की अपनी सीमा से छोटे `timeout` के साथ खास elements की प्रतीक्षा करें।
:::

:::details कोई प्रोब इस मॉनिटर की जाँच नहीं कर सकता
इसके किसी भी प्रोब के पास जवाब देने वाला `browser-runner` नहीं है, इसलिए इसकी जाँचें नहीं चलतीं। प्रोब का पेज **स्व-जाँच** के नीचे बताता है कि क्यों। Docker Compose पर `npm start`, `probe-1` वाला शुरू करता है। जो प्रोब आप खुद चलाते हैं, उसे अपना अलग चाहिए: [Run synthetic monitors](/docs/probe/custom-probe#run-synthetic-monitors) देखें।
:::

## अगले कदम

:::cards
- [कस्टम कोड मॉनिटर](/docs/monitor/custom-code-monitor): बिना ब्राउज़र के, स्क्रिप्ट से APIs जाँचें।
- [स्क्रीनशॉट दिखाना](/docs/monitor/incident-alert-templating#स्क्रीनशॉट-दिखाना): विफल रन का स्क्रीनशॉट घटना में डालें।
- [मॉनिटर रहस्य](/docs/monitor/monitor-secrets): क्रेडेंशियल को अपनी स्क्रिप्ट से बाहर रखें।
:::
