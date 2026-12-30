# सार्वजनिक API

हर स्थिति पृष्ठ कुछ रीड-ओनली JSON एंडपॉइंट का जवाब देता है: उसका अवलोकन, सारांश, अपटाइम, घटनाएं, एपिसोड, रखरखाव इवेंट और घोषणाएं। ये वही एंडपॉइंट हैं जिन्हें स्थिति पृष्ठ खुद लोड करता है, इसलिए वे ठीक वही लौटाते हैं जो किसी विज़िटर को दिखता है, और सार्वजनिक पृष्ठ के लिए किसी API कुंजी की ज़रूरत नहीं होती। इनका इस्तेमाल अपनी स्थिति को अपने ऐप, किसी चैट बॉट या दीवार पर लगी स्क्रीन में दिखाने के लिए करें।

:::cards
- [एंडपॉइंट](#एंडपॉइंट): पृष्ठ जो कुछ दिखाता है, उसके हर हिस्से के लिए एक एंडपॉइंट।
- [अवलोकन पढ़ें](#अवलोकन-पढ़ें): एक रिक्वेस्ट में पूरा पृष्ठ, curl, Node.js और Python के साथ।
- [सारांश पढ़ें](#सारांश-पढ़ें): हर संसाधन की स्थिति, और क्या रखरखाव में है।
- [किसी तारीख-सीमा का अपटाइम](#किसी-तारीख-सीमा-का-अपटाइम): हर संसाधन और समूह का अपटाइम, 90 दिन तक।
- [एरर](#एरर): हर स्टेटस कोड का मतलब।
:::

## रिक्वेस्ट का जवाब कैसे दिया जाता है

हर रिक्वेस्ट स्थिति पृष्ठ को उसकी ID से या उसके किसी कस्टम डोमेन से बताती है। OneUptime पृष्ठ ढूंढता है, वही एक्सेस नियम लागू करता है जो किसी विज़िटर पर लागू होते हैं, और JSON में जवाब देता है।

```mermaid title="स्थिति पृष्ठ API रिक्वेस्ट का जवाब कैसे दिया जाता है"
flowchart TB
    R["स्थिति पृष्ठ की ID<br/>या डोमेन वाली<br/>रिक्वेस्ट"] --> F{"सही फ़ॉर्मैट की ID,<br/>या सत्यापित<br/>डोमेन?"}
    F -->|"हां"| A{"पृष्ठ<br/>आर्काइव है?"}
    F -->|"नहीं"| E404["404: Status Page<br/>not found"]
    A -->|"नहीं"| IP{"IP अनुमति सूची<br/>कॉलर को<br/>आने देती है?"}
    A -->|"हां"| E404
    IP -->|"हां"| P{"पृष्ठ<br/>सार्वजनिक है?"}
    IP -->|"नहीं"| E403["403: IP पता<br/>ब्लॉक"]
    P -->|"नहीं"| S{"साइन इन, पासवर्ड,<br/>या API कुंजी?"}
    P -->|"हां"| OK["200, JSON के साथ"]
    S -->|"हां"| OK
    S -->|"नहीं"| E401["401: प्रमाणित<br/>नहीं"]
```

निजी पृष्ठ उस ब्राउज़र को जवाब देता है जिसने उसमें साइन इन किया हो या उसे उसके पासवर्ड से अनलॉक किया हो, या किसी ऐसे सर्वर-साइड अनुरोध को जिसमें `ApiKey` हेडर में प्रोजेक्ट API कुंजी हो। देखें [पेज कौन देख सकता है, इसे सीमित करना](/docs/status-pages/index#पेज-कौन-देख-सकता-है-इसे-सीमित-करना)।

सही फ़ॉर्मैट वाली कोई ID जो किसी स्थिति पृष्ठ की नहीं है, निजी पृष्ठ वाले रास्ते से ही गुज़रती है और उसे `401` मिलता है। अगर कोई सार्वजनिक पृष्ठ `401` लौटाता है, तो ID जांचें।

### API कुंजी से निजी स्थिति पृष्ठ पढ़ना

सर्वर-साइड इंटीग्रेशन और बैकएंड प्रॉक्सी `ApiKey` हेडर में प्रोजेक्ट API कुंजी भेजकर निजी स्थिति पृष्ठ पढ़ सकते हैं। कुंजी स्थिति पृष्ठ के प्रोजेक्ट की होनी चाहिए और उसके पास स्थिति पृष्ठ पढ़ने की अनुमति होनी चाहिए (जैसे **स्थिति पृष्ठ दर्शक**, **दर्शक**, **प्रोजेक्ट सदस्य**, **प्रोजेक्ट एडमिन**, **प्रोजेक्ट स्वामी** या **Read Project Status Page**); इसमें कुंजी के वे अनुमति या अवरोध नियम भी गिने जाते हैं जो लेबल तक सीमित हैं। देखें [OneUptime API संदर्भ](/docs/api-reference/api-reference)।

```bash
curl -H "ApiKey: $ONEUPTIME_API_KEY" \
  https://oneuptime.com/status-page-api/summary/YOUR_STATUS_PAGE_ID
```

अपनी API कुंजी सर्वर पर ही रखें और प्रोजेक्ट API कुंजी को कभी ब्राउज़र में चलने वाले क्लाइंट-साइड कोड में न डालें। निजी स्थिति पृष्ठ के जवाबों में हमेशा `Cache-Control: no-store` होता है।

## शुरू करने से पहले

- **स्थिति पृष्ठ की ID।** डैशबोर्ड में पृष्ठ खोलें (**स्थिति पृष्ठ → सभी स्थिति पृष्ठ**, फिर वह पृष्ठ)। उसके **अवलोकन** पर **स्थिति पृष्ठ विवरण** कार्ड **स्थिति पृष्ठ ID** दिखाता है।
- **बेस URL।** नीचे के सभी एंडपॉइंट `/status-page-api` के तहत हैं:

| पृष्ठ कहां चलता है | बेस URL |
| ------------------- | -------- |
| OneUptime Cloud | `https://oneuptime.com/status-page-api` |
| सेल्फ़-होस्टेड OneUptime | `https://<your-oneuptime-host>/status-page-api` |
| पृष्ठ का कोई कस्टम डोमेन | `https://status.example.com/status-page-api` |

नीचे जहां भी पाथ में `{statusPageIdOrDomain}` लिखा है, वहां आप पृष्ठ की ID या उसका कोई सत्यापित कस्टम डोमेन भेज सकते हैं, जैसे `status.example.com`। अपटाइम एंडपॉइंट सिर्फ़ ID लेता है, और डोमेन मिलने पर `401` लौटाता है।

## एंडपॉइंट

| एंडपॉइंट | मेथड | क्या लौटाता है |
| -------- | ------- | ------- |
| `/overview/{statusPageIdOrDomain}` | `GET`, `POST` | अवलोकन जो कुछ दिखाता है: समग्र स्थिति, संसाधन और समूह, सक्रिय घटनाएं और एपिसोड, अनुसूचित रखरखाव, चालू घोषणाएं, और अपटाइम बार के पीछे का डेटा। |
| `/summary/{statusPageIdOrDomain}` | `GET`, `POST` | पृष्ठ संक्षेप में: उसकी समग्र स्थिति, हर संसाधन की स्थिति और क्या कोई जारी रखरखाव उसे प्रभावित करता है, सक्रिय घटनाएँ, और जारी और आने वाला रखरखाव। |
| `/uptime/{statusPageId}` | `POST` | किसी तारीख-सीमा के लिए हर संसाधन और हर समूह का अपटाइम प्रतिशत। |
| `/incidents/{statusPageIdOrDomain}` | `GET`, `POST` | पृष्ठ पर सूचीबद्ध घटनाएं, उनके सार्वजनिक नोट और स्थिति बदलावों के साथ। |
| `/incidents/{statusPageIdOrDomain}/{incidentId}` | `GET`, `POST` | एक घटना। |
| `/episodes/{statusPageIdOrDomain}` | `GET`, `POST` | पृष्ठ पर सूचीबद्ध घटना एपिसोड। |
| `/episodes/{statusPageIdOrDomain}/{episodeId}` | `GET`, `POST` | एक एपिसोड। |
| `/scheduled-maintenance-events/{statusPageIdOrDomain}` | `GET`, `POST` | पृष्ठ पर सूचीबद्ध रखरखाव इवेंट, उनके सार्वजनिक नोट और स्थिति बदलावों के साथ। |
| `/scheduled-maintenance-events/{statusPageIdOrDomain}/{scheduledMaintenanceId}` | `GET`, `POST` | एक रखरखाव इवेंट। |
| `/announcements/{statusPageIdOrDomain}` | `GET`, `POST` | पृष्ठ पर सूचीबद्ध घोषणाएं। |
| `/announcements/{statusPageIdOrDomain}/{announcementId}` | `GET`, `POST` | एक घोषणा। |

एंडपॉइंट पृष्ठ की अपनी सेटिंग्स का पालन करते हैं, जो **आपका स्थिति पृष्ठ क्या दिखाता है** कार्ड में हैं (देखें [पेज पर क्या दिखेगा, यह चुनना](/docs/status-pages/index#पेज-पर-क्या-दिखेगा-यह-चुनना)):

- जो सूची बंद है, वह अपना एंडपॉइंट अस्वीकार कर देती है, जैसे `Incidents are not enabled on this status page.`
- हर सूची उतने पीछे तक जाती है जितना उसकी **पिछले … दिन दिखाएं** सेटिंग बताती है (डिफ़ॉल्ट 14)। घटनाओं की सूची में हर वह घटना भी होती है जो अभी हल नहीं हुई है, एपिसोड की सूची में हर वह एपिसोड जो अभी हल नहीं हुआ है, और अनुसूचित रखरखाव की सूची में हर वह इवेंट जो अभी आने वाला है या चल रहा है।
- अपनी ID से कोई घटना, एपिसोड, इवेंट या घोषणा चाहे जितनी पुरानी हो, लौटाई जाती है, इसलिए किसी पुराने आइटम का लिंक काम करता रहता है। जो आइटम पृष्ठ बिल्कुल नहीं दिखाता, जैसे किसी ऐसे मॉनिटर की घटना जो पृष्ठ पर नहीं है, वह खाली सूची के रूप में लौटता है, और निजी या स्थिति पृष्ठों से छिपाया गया एपिसोड भी। जिस एपिसोड की कोई घटना पृष्ठ पर नहीं है, उसे `404` मिलता है।

**पृष्ठ कौन-सी घटनाएं लौटाता है।** घटनाओं का एंडपॉइंट पृष्ठ के मॉनिटरों की घटनाएं लौटाता है, उनमें से वे घटाकर जो दूसरे स्थिति पृष्ठों तक सीमित हैं, और अगर पृष्ठ सिर्फ़ अपने तक सीमित घटनाएं दिखाता है, तो वे सभी घटनाएं भी घटाकर जो इस पृष्ठ तक सीमित नहीं हैं (देखें [हर ऑडियंस के लिए एक स्थिति पृष्ठ](/docs/status-pages/one-status-page-per-audience))। कोई घटना किन पृष्ठों तक सीमित है, यह जवाब में कभी शामिल नहीं होता।

**पृष्ठ अपनी घटनाओं को कैसे रखता है।** अवलोकन और घटना व एपिसोड की सूचियाँ पृष्ठ का मोड `incidentListMode` में बताती हैं: `GroupedByEpisode`, `Separate`, `IncidentsOnly`, `EpisodesOnly`, या उस पृष्ठ के अवलोकन पर `None` जो दोनों में से कुछ नहीं दिखाता। जब पृष्ठ घटनाएँ और एपिसोड दोनों दिखाता है और **एपिसोड पर संबंधित घटनाएं दिखाएं** चालू है, तो `episodes` और `activeEpisodes` में हर एपिसोड के साथ `incidents` होता है: उसकी वे घटनाएँ जो पृष्ठ दिखाता है, सबसे नई पहले, हर एक अपने `_id`, `title`, `declaredAt`, `incidentSeverity`, `currentIncidentState` और `monitors` के साथ। तब अपनी ID से पढ़ी गई घटना के साथ `partOfEpisodes` होता है: हर वह एपिसोड जिसका वह हिस्सा है, अपने `_id` और `title` के साथ। एपिसोड के अनुसार समूहित होने पर, यानी **घटनाएं एपिसोड के अनुसार समूहित करके दिखाएं** चालू होने पर, पृष्ठ एपिसोड को एक कार्ड के रूप में बनाता है और उसकी घटनाओं को घटना कार्डों से बाहर रखता है, और जिस एपिसोड में ऐसी कोई घटना नहीं है उसे सूचियों से बाहर रखा जाता है; `incidents` और `activeIncidents` में फिर भी पृष्ठ पर दिखने वाली हर घटना रहती है, इसलिए एपिसोड को अनदेखा करने वाला पाठक कोई घटना नहीं चूकता। जहाँ भी कोई घटना या एपिसोड अपने `monitors` बताता है, वे केवल पृष्ठ के अपने मॉनिटर होते हैं। जब **एपिसोड पर संबंधित घटनाएं दिखाएं** बंद होता है, तो `incidents` को छोड़ दिया जाता है (एपिसोड पर व्यक्तिगत घटनाओं के शीर्षक नहीं भेजे जाते); जब **घटनाएं एपिसोड के अनुसार समूहित करके दिखाएं** चालू हो, तो प्रत्येक एपिसोड इसके बजाय `incidentIds` रखता है ताकि पाठक उन घटनाओं को एपिसोड कार्ड में समूहित रख सकें।

## अवलोकन पढ़ें

अवलोकन पूरे पृष्ठ के लिए एक रिक्वेस्ट है। यह वही डेटा है जिसे स्थिति पृष्ठ बनाता है, और यह ज़्यादा से ज़्यादा 15 सेकंड पुराना होता है।

अपटाइम बार के दिन UTC दिन होते हैं, जब तक आप कोई टाइम ज़ोन न बताएँ: किसी `GET` में `?timezone=Asia/Shanghai` जोड़ें, या किसी `POST` की बॉडी के रूप में `{"timezone": "Asia/Shanghai"}` भेजें, तो `uptimeDailyAggregate` और `monitorGroupUptimeDailyAggregate` उस ज़ोन के दिनों में बाँटे जाते हैं, जैसे स्थिति पृष्ठ हर आगंतुक के लिए माँगता है। जिस ज़ोन को सर्वर नहीं जानता वह UTC माना जाता है, और दोनों अपने `timezone` में बताते हैं कि उन्हें किस ज़ोन में बाँटा गया। [सेवा समय](/docs/status-pages/resources-and-groups#अपटाइम-प्रतिशत-और-इतिहास-चार्ट) वाले पृष्ठ पर ये हमेशा सेवा समय के टाइम ज़ोन के दिन होते हैं।

`monitorStatusTimelines` में अपटाइम बार की अवधि के दौरान पृष्ठ के मॉनिटरों के स्थिति बदलाव होते हैं, सबसे नए पहले, ज़्यादा से ज़्यादा 10,000: जिस पृष्ठ के मॉनिटरों की स्थिति बार-बार बदलती है, उस पर यह जवाब का अधिकांश हिस्सा होता है। स्थिति पृष्ठ इनसे कुछ नहीं बनाता और इनके बिना अवलोकन माँगता है, और आप भी ऐसा कर सकते हैं: किसी `GET` में `?monitorStatusTimelines=false` जोड़ें, या किसी `POST` की बॉडी के रूप में `{"monitorStatusTimelines": false}` भेजें। बार और अपटाइम प्रतिशत `uptimeDailyAggregate`, `monitorGroupUptimeDailyAggregate` और `monitorGroupMergedDowntime` से पढ़े जाते हैं, जिन्हें सर्वर हर स्थिति बदलाव से मापता है।

:::tabs
@tab curl
```bash
curl https://oneuptime.com/status-page-api/overview/YOUR_STATUS_PAGE_ID
```
@tab Node.js
```javascript title="status.mjs"
// Node.js 18 or later: fetch is built in. Run with `node status.mjs`.
const statusPageId = "YOUR_STATUS_PAGE_ID";

const response = await fetch(
  `https://oneuptime.com/status-page-api/overview/${statusPageId}`,
);
const body = await response.json();

if (!response.ok) {
  throw new Error(`${response.status}: ${body.error}`);
}

console.log(body.overallStatus?.name); // "Operational"
```
@tab Python
```python title="status.py"
# Python 3, standard library only. Run with `python3 status.py`.
import json
import urllib.request

STATUS_PAGE_ID = "YOUR_STATUS_PAGE_ID"
url = f"https://oneuptime.com/status-page-api/overview/{STATUS_PAGE_ID}"

with urllib.request.urlopen(url, timeout=10) as response:
    overview = json.load(response)

print((overview.get("overallStatus") or {}).get("name"))  # Operational
```
:::

समग्र स्थिति पृष्ठ के मॉनिटरों और मॉनिटर समूहों की मौजूदा स्थितियों में सबसे खराब होती है, यानी सबसे ऊंची प्राथमिकता वाली। जिन संसाधनों को पृष्ठ **निगरानी नहीं** के रूप में दिखाता है, और जो `notMonitoredResourceIds` में सूचीबद्ध हैं, वे इसमें नहीं गिने जाते। एक मॉनिटर स्थिति ऐसी दिखती है:

```json
{
  "_id": "cc80b385-4190-42a3-ae8b-9b391e90d79f",
  "name": "Operational",
  "color": { "_type": "Color", "value": "#2ab57d" },
  "isOperationalState": true,
  "priority": 1
}
```

### अवलोकन क्या लौटाता है

| कुंजी | इसमें क्या होता है |
| --- | ------------- |
| `overallStatus` | पृष्ठ की समग्र स्थिति, ऊपर जैसी एक मॉनिटर स्थिति। जिस पृष्ठ पर कुछ नहीं होता, उसे प्रोजेक्ट की सबसे कम प्राथमिकता वाली स्थिति मिलती है, और जिस पृष्ठ के सभी संसाधन **निगरानी नहीं** हैं, उसे `null` मिलता है। |
| `statusPage` | पृष्ठ की सार्वजनिक सेटिंग्स: उसका शीर्षक, विवरण, ब्रांडिंग और वह क्या दिखाता है। [सेवा समय](/docs/status-pages/resources-and-groups#अपटाइम-प्रतिशत-और-इतिहास-चार्ट) वाले पृष्ठ पर `serviceHours` और `serviceHoursTimezone` भी, और छुट्टियाँ छोड़े जाने पर `serviceHoursExceptHolidays`। |
| `statusPageResources` | हर संसाधन: उसका डिस्प्ले नाम, विवरण, समूह, मॉनिटर या मॉनिटर समूह, और डिस्प्ले विकल्प। |
| `resourceGroups` | समूह, नेस्टेड समूहों के लिए `parentStatusPageGroupId` के साथ। |
| `monitorStatuses` | प्रोजेक्ट की हर मॉनिटर स्थिति, सबसे कम प्राथमिकता से सबसे ऊंची तक। |
| `monitorGroupCurrentStatuses`, `monitorsInGroup` | पृष्ठ पर हर मॉनिटर समूह की मौजूदा स्थिति, और उसमें शामिल मॉनिटर। |
| `notMonitoredResourceIds` | उन संसाधनों की ID जिन्हें पृष्ठ **निगरानी नहीं** के रूप में दिखाता है: ऐसा मॉनिटर जिसकी निगरानी बंद है, या ऐसा मॉनिटर समूह जिसके सभी मॉनिटरों की निगरानी बंद है। इसमें `notMonitoredYetResourceIds` के संसाधन भी शामिल हैं। ये कोई स्थिति तय नहीं करते, और ऐसे समूह की `monitorGroupCurrentStatuses` में कोई प्रविष्टि नहीं होती। |
| `notMonitoredYetResourceIds` | उन संसाधनों की ID जिन्हें पृष्ठ **अभी तक निगरानी नहीं** के रूप में दिखाता है: ऐसा मॉनिटर जिसकी अभी तक कोई जांच नहीं हुई और जो अब भी उसी चालू स्थिति में है जिसमें हर मॉनिटर शुरू होता है, या ऐसा मॉनिटर समूह जिसके किसी भी मॉनिटर की अभी तक जांच नहीं हुई। |
| `uptimeDailyAggregate`, `monitorGroupUptimeDailyAggregate`, `monitorGroupMergedDowntime`, `statusPageHistoryChartBarColorRules` | वह डेटा जिससे अपटाइम बार बनते हैं, और पृष्ठ के बार रंग नियम। सेवा समय वाले पृष्ठ पर हर दिन `serviceSeconds` में बताता है कि उसके कितने सेकंड सेवा समय में आते हैं: बंद दिन पर `0`। |
| `monitorStatusTimelines` | अपटाइम बार की अवधि के दौरान पृष्ठ के मॉनिटरों के स्थिति बदलाव, सबसे नए पहले, ज़्यादा से ज़्यादा 10,000। इनके बिना अवलोकन माँगने पर ये नहीं आते। |
| `activeIncidents`, `incidentPublicNotes`, `incidentStateTimelines`, `incidentStates` | पृष्ठ पर दिखने वाली अनसुलझी घटनाएं, उनके सार्वजनिक नोट और स्थिति बदलाव, और प्रोजेक्ट की घटना स्थितियां। |
| `timelineIncidents` | अपटाइम बार की अवधि की घटनाएं, सुलझी हुई भी, बार के टूलटिप के लिए। |
| `timelineEpisodes` | ऐसे पेज पर जो एपिसोड दिखाता है लेकिन घटनाएं नहीं — या ऐसे पेज पर जो **एपिसोड पर संबंधित घटनाएं दिखाएं** बंद रखकर घटनाओं को एपिसोड के अनुसार समूहित करता है — अपटाइम बार के टूलटिप और दैनिक संवाद उन समूहित घटनाओं के स्थान पर जो सूची दिखाते हैं: बार की अवधि में किसी घटना के पीछे का हर एपिसोड, उसकी प्रत्येक दर्शित घटना के केवल `declaredAt` और पेज के `monitors` के साथ। अन्य सभी पेजों पर खाली। |
| `activeEpisodes`, `episodePublicNotes`, `episodeStateTimelines` | घटना एपिसोड के लिए वही जानकारी। प्रत्येक एपिसोड में `monitors` होते हैं (पेज के वे मॉनिटर जिन पर उसकी दर्शित घटनाएं हैं), और जब पेज घटनाएं भी दिखाता है, तो `incidents` (या **एपिसोड पर संबंधित घटनाएं दिखाएं** बंद रखकर समूहित करने पर `incidentIds`)। |
| `incidentListMode` | पृष्ठ अपनी घटनाओं और एपिसोड को कैसे रखता है: `GroupedByEpisode`, `Separate`, `IncidentsOnly`, `EpisodesOnly` या `None`। |
| `scheduledMaintenanceEvents`, `scheduledMaintenanceEventsPublicNotes`, `scheduledMaintenanceStateTimelines`, `scheduledMaintenanceStates` | रखरखाव इवेंट जो अभी आने वाले हैं या चल रहे हैं, उनके सार्वजनिक नोट और स्थिति बदलाव। |
| `timelineScheduledMaintenanceEvents` | अपटाइम बार की अवधि के वे रखरखाव इवेंट जो शुरू हो चुके हैं, जारी या समाप्त, बार के टूलटिप और हर दिन के डायलॉग के लिए: पृष्ठ पर दिखने वाले इवेंट जिनमें पृष्ठ का कोई मॉनिटर शामिल है, हर एक के साथ केवल पृष्ठ के मॉनिटर। |
| `activeAnnouncements` | अभी दिख रही घोषणाएं: शुरू हो चुकी और खत्म नहीं हुई। |

## सारांश पढ़ें

सारांश वह अवलोकन है जिसे उतना छोटा किया गया है जितना कोई मॉनिटरिंग टूल किसी पृष्ठ से पूछता है: हर संसाधन की स्थिति, और क्या कोई जारी रखरखाव इवेंट उसे प्रभावित करता है। पृष्ठ चाहे जितना इतिहास दिखाए, यह छोटा रहता है, और किसी दूसरे OneUptime का [बाहरी स्थिति पृष्ठ मॉनिटर](/docs/monitor/external-status-page-monitor#oneuptime-स्थिति-पृष्ठ) यही पढ़ता है। यह उसी कैश से आता है जिससे अवलोकन आता है, उन्हीं पहुँच नियमों के बाद।

```bash
curl https://oneuptime.com/status-page-api/summary/YOUR_STATUS_PAGE_ID
```

जवाब:

```json
{
  "overallStatus": {
    "name": "Operational",
    "color": "#2ab57d",
    "isOperational": true
  },
  "resources": [
    {
      "id": "cfffa3c3-fdf3-4cd7-9585-d6d408a14663",
      "name": "Checkout API",
      "groupName": "Core / APIs",
      "currentStatus": {
        "name": "Operational",
        "color": "#2ab57d",
        "isOperational": true
      },
      "isMonitored": true,
      "isUnderMaintenance": true
    }
  ],
  "activeIncidents": [],
  "ongoingScheduledMaintenance": [
    {
      "id": "6a1e2a3b-0f4c-4d5e-8f60-718293a4b5c6",
      "title": "Database upgrade",
      "startsAt": "2026-10-25T02:00:00.000Z",
      "endsAt": "2026-10-25T04:00:00.000Z",
      "state": "Ongoing",
      "affectedResourceIds": ["cfffa3c3-fdf3-4cd7-9585-d6d408a14663"]
    }
  ],
  "upcomingScheduledMaintenance": []
}
```

| कुंजी | सारांश में क्या होता है |
| --- | -------------- |
| `overallStatus` | पृष्ठ की समग्र स्थिति, जैसी उसका बैनर दिखाता है: `name`, `color` और `isOperational`। जब पृष्ठ का हर संसाधन **निगरानी नहीं** होता, तो `null`। |
| `resources` | पृष्ठ पर दिखने वाला हर संसाधन, उसी क्रम में: पृष्ठ पर उसका `name`, ऊपर के समूहों सहित उसका `groupName`, उसका `currentStatus`, `isMonitored`, और `isUnderMaintenance`। |
| `activeIncidents` | पृष्ठ पर दिखने वाली अनसुलझी घटनाएँ, हर एक के साथ उन संसाधनों के `affectedResourceIds` जिन्हें वह प्रभावित करती है।ऐसे पृष्ठ पर जो एपिसोड दिखाता है पर घटनाएँ नहीं, उसके सक्रिय एपिसोड, जिन्हें उसका अवलोकन उसकी सक्रिय घटनाओं के रूप में दिखाता है। |
| `ongoingScheduledMaintenance`, `upcomingScheduledMaintenance` | जारी और आने वाले रखरखाव इवेंट, हर एक के साथ उसके `affectedResourceIds`। |

जब पृष्ठ किसी संसाधन की स्थिति नहीं दिखाता, और जब `isMonitored` `false` होता है, तो उसका `currentStatus` `null` होता है: तब संसाधन की कोई जाँच नहीं होती, क्योंकि उसके मॉनिटर की निगरानी बंद है या उसके मॉनिटर समूह के हर मॉनिटर की निगरानी बंद है, इसलिए पृष्ठ उसे **निगरानी नहीं** के रूप में दिखाता है, या अभी तक उसकी कोई जांच नहीं हुई, इसलिए पृष्ठ उसे **अभी तक निगरानी नहीं** के रूप में दिखाता है। जब तक कोई जारी इवेंट संसाधन के किसी मॉनिटर या उसके मॉनिटर समूह के किसी मॉनिटर का नाम लेता है, `isUnderMaintenance` `true` रहता है, चाहे वे मॉनिटर किसी भी स्थिति में हों।

## किसी तारीख-सीमा का अपटाइम

`POST /uptime/{statusPageId}` पृष्ठ के हर संसाधन और समूह का दो तारीखों के बीच का अपटाइम लौटाता है। दोनों तारीखें वैकल्पिक हैं:

| फ़ील्ड | डिफ़ॉल्ट | नोट्स |
| ----- | ------- | ----- |
| `startDate` | 14 दिन पहले | ISO 8601 तारीख और समय। |
| `endDate` | अभी | `startDate` से पहले नहीं हो सकती। सीमा ज़्यादा से ज़्यादा 90 दिन की हो सकती है। |

:::tabs
@tab curl
```bash
curl -X POST https://oneuptime.com/status-page-api/uptime/YOUR_STATUS_PAGE_ID \
  -H "Content-Type: application/json" \
  -d '{"startDate": "2026-09-01T00:00:00Z", "endDate": "2026-09-30T23:59:59Z"}'
```
@tab Node.js
```javascript title="uptime.mjs"
// Node.js 18 or later. Run with `node uptime.mjs`.
const statusPageId = "YOUR_STATUS_PAGE_ID";

const response = await fetch(
  `https://oneuptime.com/status-page-api/uptime/${statusPageId}`,
  {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({
      startDate: "2026-09-01T00:00:00Z",
      endDate: "2026-09-30T23:59:59Z",
    }),
  },
);
const uptime = await response.json();

for (const group of uptime.groupUptimes) {
  console.log(group.statusPageGroupName, group.uptimePercent);
}
```
@tab Python
```python title="uptime.py"
# Python 3, standard library only. Run with `python3 uptime.py`.
import json
import urllib.request

STATUS_PAGE_ID = "YOUR_STATUS_PAGE_ID"

request = urllib.request.Request(
    f"https://oneuptime.com/status-page-api/uptime/{STATUS_PAGE_ID}",
    data=json.dumps(
        {"startDate": "2026-09-01T00:00:00Z", "endDate": "2026-09-30T23:59:59Z"}
    ).encode(),
    headers={"Content-Type": "application/json"},
    method="POST",
)

with urllib.request.urlopen(request, timeout=10) as response:
    uptime = json.load(response)

for group in uptime["groupUptimes"]:
    print(group["statusPageGroupName"], group["uptimePercent"])
```
:::

जवाब:

```json
{
  "statusPageResourceUptimes": [
    {
      "statusPageResourceId": {
        "_type": "ObjectID",
        "value": "cfffa3c3-fdf3-4cd7-9585-d6d408a14663"
      },
      "uptimePercent": 99.98,
      "statusPageResourceName": "Checkout API",
      "currentStatus": {
        "_id": "cc80b385-4190-42a3-ae8b-9b391e90d79f",
        "name": "Operational",
        "color": { "_type": "Color", "value": "#2ab57d" },
        "isOperationalState": true,
        "priority": 1
      },
      "isMonitored": true
    }
  ],
  "groupUptimes": [
    {
      "statusPageGroupId": {
        "_type": "ObjectID",
        "value": "df7632c4-c5c0-453c-88bf-9ee3d68d45f2"
      },
      "parentStatusPageGroupId": null,
      "uptimePercent": 99.98,
      "statusPageResourceUptimes": [
        {
          "statusPageResourceId": {
            "_type": "ObjectID",
            "value": "8175534f-aa77-456c-ad5b-b8e7b85876aa"
          },
          "uptimePercent": 99.98,
          "statusPageResourceName": "Web app",
          "currentStatus": {
            "_id": "cc80b385-4190-42a3-ae8b-9b391e90d79f",
            "name": "Operational",
            "color": { "_type": "Color", "value": "#2ab57d" },
            "isOperationalState": true,
            "priority": 1
          },
          "isMonitored": true
        }
      ],
      "statusPageGroupName": "Web",
      "currentStatus": {
        "_id": "cc80b385-4190-42a3-ae8b-9b391e90d79f",
        "name": "Operational",
        "color": { "_type": "Color", "value": "#2ab57d" },
        "isOperationalState": true,
        "priority": 1
      },
      "isMonitored": true
    }
  ],
  "startDate": "2026-09-01T00:00:00.000Z",
  "endDate": "2026-09-30T23:59:59.000Z"
}
```

| कुंजी | इसमें क्या होता है |
| --- | ------------- |
| `statusPageResourceUptimes` | वे संसाधन जो किसी समूह में नहीं हैं, यानी जो विज़िटर पृष्ठ के सबसे ऊपर देखते हैं। |
| `groupUptimes` | हर समूह के लिए एक एंट्री। किसी समूह के `uptimePercent` और `currentStatus` उसके नीचे के हर संसाधन को कवर करते हैं, नेस्टेड समूहों सहित; उसका `statusPageResourceUptimes` सिर्फ़ सीधे उसमें मौजूद संसाधनों को सूचीबद्ध करता है। `parentStatusPageGroupId` से ट्री दोबारा बनाएं। |
| `uptimePercent` | संसाधन या समूह की अपनी परिशुद्धता तक राउंड किया गया। `null`, जब संसाधन या समूह अपटाइम प्रतिशत नहीं दिखाता। |
| `currentStatus` | `null`, जब संसाधन या समूह अपनी मौजूदा स्थिति नहीं दिखाता। |
| `isMonitored` | `false`, जब पृष्ठ संसाधन को **निगरानी नहीं** के रूप में दिखाता है, और किसी समूह के लिए तब, जब उसके नीचे का हर संसाधन ऐसा हो। तब उसका `currentStatus` `null` होता है। |

समय डाउनटाइम के रूप में तब गिना जाता है जब उसकी मॉनिटर स्थिति पृष्ठ की **डाउनटाइम के रूप में गिना जाता है** स्थितियों में से एक हो। सेवा समय वाले पृष्ठ पर केवल उसके भीतर का समय गिना जाता है, और उत्तर उसे उन्हीं कुंजियों से बताता है जिनसे अवलोकन का `statusPage` बताता है।

## घटनाएं, एपिसोड, रखरखाव और घोषणाएं

इनमें से हर एंडपॉइंट, सूची वाले और एक आइटम वाले दोनों, `POST` के साथ-साथ `GET` का भी जवाब देता है।

:::tabs
@tab curl
```bash
# The incidents the page lists
curl https://oneuptime.com/status-page-api/incidents/YOUR_STATUS_PAGE_ID

# One maintenance event
curl https://oneuptime.com/status-page-api/scheduled-maintenance-events/YOUR_STATUS_PAGE_ID/EVENT_ID
```
@tab Node.js
```javascript title="incidents.mjs"
// Node.js 18 or later. Run with `node incidents.mjs`.
const statusPageId = "YOUR_STATUS_PAGE_ID";

const response = await fetch(
  `https://oneuptime.com/status-page-api/incidents/${statusPageId}`,
);
const { incidents } = await response.json();

for (const incident of incidents) {
  console.log(incident.title, incident.currentIncidentState?.name);
}
```
@tab Python
```python title="incidents.py"
# Python 3, standard library only. Run with `python3 incidents.py`.
import json
import urllib.request

STATUS_PAGE_ID = "YOUR_STATUS_PAGE_ID"
url = f"https://oneuptime.com/status-page-api/incidents/{STATUS_PAGE_ID}"

with urllib.request.urlopen(url, timeout=10) as response:
    incidents = json.load(response)["incidents"]

for incident in incidents:
    print(incident["title"], (incident.get("currentIncidentState") or {}).get("name"))
```
:::

| एंडपॉइंट | जवाब में कुंजियां |
| -------- | -------------------- |
| घटनाएं | `incidents`, `incidentPublicNotes`, `incidentStateTimelines`, `incidentStates`, `statusPageResources`, `monitorsInGroup`, `incidentListMode` |
| एपिसोड | `episodes`, `episodePublicNotes`, `episodeStateTimelines`, `incidentStates`, `statusPageResources`, `monitorsInGroup`, `incidentListMode` |
| रखरखाव इवेंट | `scheduledMaintenanceEvents`, `scheduledMaintenanceEventsPublicNotes`, `scheduledMaintenanceStateTimelines`, `scheduledMaintenanceStates`, `statusPageResources`, `monitorsInGroup` |
| घोषणाएं | `announcements`, `statusPageResources`, `monitorsInGroup` |

एक आइटम वाली रिक्वेस्ट उन्हीं कुंजियों के साथ जवाब देती है, जिनमें वह एक रिकॉर्ड होता है।

## एरर

एरर एक स्टेटस कोड और कारण बताने वाली JSON बॉडी के साथ जवाब देता है:

```json
{ "error": "You can only get uptime for 90 days. Please select a date range within 90 days." }
```

| स्टेटस | कब |
| ------ | ---- |
| `400` | रिक्वेस्ट कुछ ऐसा मांगती है जो पृष्ठ नहीं दिखाता, जैसे कोई बंद सूची, अपटाइम की सीमा 90 दिन से लंबी है या शुरू होने से पहले खत्म होती है, या `ApiKey` हेडर अमान्य, समाप्त या अक्षम है। |
| `401` | पृष्ठ निजी है, और रिक्वेस्ट के पास उसके लिए न कोई साइन-इन सेशन है, न पासवर्ड और न ही `ApiKey` हेडर। सही फ़ॉर्मैट वाली कोई ID जो किसी स्थिति पृष्ठ की नहीं है, उसे भी `401` मिलता है। |
| `402` | `ApiKey` हेडर ऐसे प्रोजेक्ट का है जिसके प्लान में API कुंजियां शामिल नहीं हैं। |
| `403` | पृष्ठ की IP अनुमति सूची में कॉलर का पता नहीं है। |
| `404` | ID सही फ़ॉर्मैट की नहीं है, कोई सत्यापित कस्टम डोमेन मेल नहीं खाता, पृष्ठ आर्काइव है, या `ApiKey` हेडर किसी अन्य प्रोजेक्ट का है। जिस एपिसोड की कोई घटना पृष्ठ पर नहीं है, उसे भी `404` मिलता है। |
| `422` | `ApiKey` हेडर पृष्ठ के प्रोजेक्ट का है, लेकिन उसके पास यह स्थिति पृष्ठ पढ़ने की अनुमति नहीं है (या लेबल तक सीमित अनुमतियां या कोई अवरोध नियम उसे बाहर रखते हैं)। |

## स्थिति पृष्ठ पढ़ने के दूसरे तरीके

- **RSS।** हर स्थिति पृष्ठ `/rss` देता है, जो उसकी घटनाओं और एपिसोड, घोषणाओं और रखरखाव इवेंट का फ़ीड है, हर आइटम पर वही तारीख़ होती है जो पृष्ठ पर है, और उसकी घटनाएँ वैसे ही रखी जाती हैं जैसे पृष्ठ उन्हें रखता है। देखें [embed होने वाला badge और RSS feed](/docs/status-pages/index#एम्बेड-करने-योग्य-बैज-और-rss-फ़ीड)।
- **llms.txt।** `/rss` के साथ ही हर स्थिति पृष्ठ `/llms.txt` भी देता है, जो AI एजेंटों को RSS फ़ीड और अवलोकन JSON का पता बताता है।
- **MCP।** AI एजेंट OneUptime के MCP सर्वर `https://oneuptime.com/mcp` के ज़रिए बिना API कुंजी के पृष्ठ पढ़ सकते हैं, पृष्ठ की ID या डोमेन को `statusPageIdOrDomain` के रूप में देकर। यह डिफ़ॉल्ट रूप से चालू रहता है; इसे पृष्ठ के साइड मेन्यू में **उन्नत → साझाकरण और रिपोर्ट** (**MCP** टैब पर) के तहत **MCP सर्वर सक्षम करें** से बंद करें। देखें [MCP सर्वर](/docs/ai/mcp-server)।
- **REST API।** स्थिति पृष्ठ, संसाधन, सब्सक्राइबर और घोषणाएं बनाने या बदलने के लिए, API कुंजी के साथ [OneUptime API](/docs/api-reference/api-reference) इस्तेमाल करें।

## अगले कदम

:::cards
- [स्थिति पृष्ठ अवलोकन](/docs/status-pages/index): स्थिति पृष्ठ क्या दिखाता है, और उसे कौन देख सकता है।
- [स्थिति पृष्ठ संसाधन और समूह](/docs/status-pages/resources-and-groups): ये एंडपॉइंट जो संसाधन और समूह लौटाते हैं।
- [हर ऑडियंस के लिए एक स्थिति पृष्ठ](/docs/status-pages/one-status-page-per-audience): एक पृष्ठ कोई घटना क्यों दिखाता है जो दूसरा नहीं दिखाता।
- [स्थिति पृष्ठ ब्रांडिंग और डोमेन](/docs/status-pages/branding-and-domains): पृष्ठ, और ये एंडपॉइंट, अपने डोमेन पर उपलब्ध कराएं।
:::
