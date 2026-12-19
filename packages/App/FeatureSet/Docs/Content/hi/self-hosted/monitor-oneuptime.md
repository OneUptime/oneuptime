# OneUptime की निगरानी करें

OneUptime चलते समय यह दर्ज करता है कि उसका काम कैसा चल रहा है: वे अनुरोध जिनका वह जवाब देता है, वे जॉब जिन्हें वह क्यू में डालता और चलाता है, उसके डेटाबेस, उसका इवेंट लूप, वह टेलीमेट्री जो वह लेता है और वे सूचनाएँ जो वह भेजता है, साथ में उसी काम के ट्रेस और लॉग। इन्हें किसी OneUptime प्रोजेक्ट, OpenTelemetry Collector, Datadog, या Prometheus और Grafana को भेजें, और आपको धीमी क्यू या विफल होता जॉब उन लोगों से पहले दिख जाएगा जो OneUptime पर निर्भर हैं।

:::cards
- [इसे इसी OneUptime को भेजें](#इसे-इसी-oneuptime-को-भेजें): Admin Dashboard में एक स्विच, साथ में एक प्रोजेक्ट, एक डैशबोर्ड और अलर्ट।
- [इसे चालू करें](#इसे-चालू-करें): एक्सपोर्टर की सेटिंग्स, और हर Docker Compose सेवा का स्विच।
- [इसे कहाँ भेजें](#इसे-कहाँ-भेजें): कोई OneUptime प्रोजेक्ट, कोई कलेक्टर, Datadog, Prometheus।
- [शुरुआत के लिए अलर्ट](#शुरुआत-के-लिए-अलर्ट): सात अलर्ट, हर एक अपनी क्वेरी के साथ।
- [मेट्रिक्स](#मेट्रिक्स): हर मेट्रिक, उसकी इकाई और एट्रिब्यूट के साथ।
:::

## यह कैसे काम करता है

```mermaid title="बाहर जाने के दो रास्ते"
flowchart TB
    oneuptime["OneUptime की सेवाएँ:<br/>app, worker, प्रोब, runner"]
    otlp["HTTP पर OTLP:<br/>ट्रेस, मेट्रिक्स, लॉग"]
    scrape["हर सेवा के एक पोर्ट<br/>पर /metrics"]
    backend["कोई OneUptime प्रोजेक्ट,<br/>कोई कलेक्टर, Datadog,<br/>Prometheus"]
    prometheus["Prometheus,<br/>फिर Grafana"]
    oneuptime -->|"भेजता है"| otlp
    otlp --> backend
    oneuptime -->|"परोसता है"| scrape
    prometheus -->|"स्क्रेप करता है"| scrape
```

OneUptime अपने ट्रेस, मेट्रिक्स और लॉग OTLP पर आपके सेट किए एंडपॉइंट को भेजता है, और वही मेट्रिक्स Prometheus के फ़ॉर्मैट में भी परोस सकता है, ताकि कोई Prometheus उन्हें स्क्रेप करे। दोनों में से कोई एक इस्तेमाल करें, या दोनों: वे एक जैसे मेट्रिक्स पढ़ते हैं।

## शुरू करने से पहले

- **जहाँ हो सके, इसे किसी दूसरे OneUptime को भेजें।** OneUptime Cloud, या कोई दूसरा इंस्टॉलेशन, तब भी आपको बताता रहता है जब यह धीमा या बंद हो। जो इंस्टॉलेशन ख़ुद पर नज़र रखता है, जैसा [इसे इसी OneUptime को भेजें](#इसे-इसी-oneuptime-को-भेजें) सेट करता है, वह रुकते ही किसी को कुछ नहीं बताता, और जब उस पर ज़्यादा भार होता है, तो उसकी अपनी टेलीमेट्री भार और बढ़ाती है।
- **जब यह ख़ुद को भेजता है, तो लॉग स्तर INFO पर रखें।** DEBUG पर OneUptime टेलीमेट्री लेते समय लॉग लिखता है, इसलिए जो लॉग वह ख़ुद को भेजता है वे और लॉग बनाते हैं, और वे फिर और। Admin Dashboard का स्विच भेजे जाने वाले लॉग को INFO और उससे ऊपर रखता है। अगर आपका अपना एंडपॉइंट यही OneUptime है, तो `config.env` में `LOG_LEVEL`, या Helm चार्ट में `logLevel`, को `INFO` या उससे ऊपर रहने दें।
- **इस पर बाहर से भी नज़र रखें।** जब यह रुकता है, तो इसकी अपनी टेलीमेट्री भी रुक जाती है। Docker Compose में `SELF_HEARTBEAT_URL` या Helm चार्ट में `selfMonitoring.heartbeatUrl` से इसे OneUptime Cloud को हार्टबीट भेजने दें, और इसके रुकने पर आपको पता चल जाएगा। [Docker Compose](/docs/installation/docker-compose) और [Kubernetes और Helm](/docs/installation/kubernetes) गाइड "OneUptime पर बाहर से नज़र रखें" के अंतर्गत बताती हैं कि कैसे।

## इसे इसी OneUptime को भेजें

सेल्फ़-होस्टेड OneUptime पर, एक स्विच उसकी टेलीमेट्री उसके अपने एक प्रोजेक्ट को भेजता है, `config.env` या Helm वैल्यू में कोई बदलाव किए बिना, और बिना रीस्टार्ट के। कोई मास्टर एडमिन **Admin Dashboard → सेटिंग्स → सर्वर → इस OneUptime की निगरानी करें** खोलता है, जिसे **OneUptime स्वास्थ्य** के नीचे की **OneUptime की निगरानी करें** पंक्ति भी खोलती है, और **OneUptime की अपनी टेलीमेट्री भेजें** चालू करता है। यह ये चीज़ें बनाता है, या पहले बनाई गई चीज़ें फिर से ढूँढ लेता है:

- एक प्रोजेक्ट, **OneUptime (this instance)**, जिसका स्वामी वह मास्टर एडमिन है जिसने इसे चालू किया।
- उसमें एक सर्वर [इंजेशन कुंजी](/docs/telemetry/ingestion-keys), जिसके साथ OneUptime की सेवाएँ भेजती हैं।
- एक डैशबोर्ड, **OneUptime**: रूट के हिसाब से अनुरोध और 5xx जवाब, हर क्यू में प्रतीक्षा कर रहे जॉब, डेटाबेस के कनेक्शन, इंजेशन ने क्या लिया और क्या अस्वीकार किया, हर सेवा का इवेंट लूप और मेमोरी, और भेजी गई और विफल सूचनाएँ।
- [नीचे दिए अलर्ट](#शुरुआत-के-लिए-अलर्ट) में से हर एक के लिए एक [मेट्रिक्स मॉनिटर](/docs/monitor/metrics-monitor), सिवाय `OneUptimeMetricsDown` के, जो ऐसी सीरीज़ पढ़ता है जिसे सिर्फ़ Prometheus दर्ज करता है। हर एक अलर्ट खोलता है।

एक मिनट के भीतर, OneUptime सर्वर की हर प्रोसेस अपने मेट्रिक्स, ट्रेस और लॉग वहाँ सेवा `api` के रूप में भेजना शुरू कर देती है, और हर ग्लोबल प्रोब भी अपने अगले चेक-इन पर, `probe` के रूप में। पेज हर सेवा को उसके आते ही सूचीबद्ध करता है, साथ में यह कि उससे आख़िरी बार कब कुछ मिला। किसी प्रोजेक्ट के प्रोब, Runner और ingress वहाँ कुछ नहीं भेजते।

जब तक यह चालू है:

- **सेवाओं के अपने स्विच पीछे हट जाते हैं।** `true` वाला `DISABLE_TELEMETRY_FOR_APP` या `DISABLE_TELEMETRY_FOR_PROBE`, या Helm चार्ट में `true` वाला `disableTelemetryCollection`, अब सर्वर और ग्लोबल प्रोब की टेलीमेट्री को बंद नहीं रखता।
- **आपका अपना एंडपॉइंट पहले आता है।** जिस सेवा का एनवायरनमेंट `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT` या `openTelemetryExporter.endpoint` से कोई एंडपॉइंट बताता है, वह पहले की तरह वहीं भेजती है, इस प्रोजेक्ट को नहीं। पेज यह बताता है।
- **यह अपनी ही टेलीमेट्री का चक्र नहीं बनाता।** यह जो लॉग भेजता है वे INFO पर रुक जाते हैं, `LOG_LEVEL` चाहे जो कहे। जो अनुरोध इसकी अपनी टेलीमेट्री अंदर लाते हैं, उन्हें न ट्रेस किया जाता है और न DEBUG पर लॉग किया जाता है, और यह जो कुछ भेजता है उस पर रिसोर्स एट्रिब्यूट `oneuptime.self` होता है, जिसका मान `true` होता है।

स्विच बंद करें, और हर सेवा एक मिनट के भीतर भेजना बंद कर देती है। प्रोजेक्ट, उसका डैशबोर्ड, उसके मॉनिटर और उनका डेटा बने रहते हैं, और इसे फिर से चालू करने पर उसी प्रोजेक्ट को भेजा जाता है। आपने जो डैशबोर्ड या मॉनिटर हटाया, वह फिर से नहीं बनाया जाता। जो प्रोजेक्ट हटा दिया गया था, वह अपनी हर चीज़ के साथ फिर से बनाया जाता है, और जो कुंजी हटा दी गई, बंद कर दी गई या समाप्त हो गई, उसकी जगह नई कुंजी आ जाती है।

प्रोजेक्ट उसी OneUptime पर है जिस पर वह नज़र रखता है, इसलिए OneUptime के रुकते ही वह चुप हो जाता है। किसी दूसरे OneUptime को भी हार्टबीट भेजते रहें, जैसा [शुरू करने से पहले](#शुरू-करने-से-पहले) कहता है: पेज दिखाता है कि उस हार्टबीट का जवाब मिल रहा है या नहीं। OneUptime Cloud में ऐसा कोई स्विच नहीं है, क्योंकि उस पर उसकी अपनी टीम नज़र रखती है।

## इसे चालू करें

OneUptime को ऐसे एंडपॉइंट की ओर इंगित करें जो HTTP पर OTLP लेता है:

:::tabs
@tab Kubernetes
```yaml
openTelemetryExporter:
  endpoint: https://oneuptime.example.com/otlp
  headers: x-oneuptime-token=YOUR_INGESTION_KEY
```
OneUptime का कोड चलाने वाला हर पॉड इसे भेजता है: `app`, `worker`, प्रोब, `nginx`, ग्लोबल Runner और बाकी सब। जिस वर्कलोड का `disableTelemetryCollection` `true` है, वह कुछ नहीं भेजता; डिफ़ॉल्ट रूप से हर एक `false` होता है।
@tab Docker Compose
```bash
OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT=https://oneuptime.example.com/otlp
OPENTELEMETRY_EXPORTER_OTLP_HEADERS=x-oneuptime-token=YOUR_INGESTION_KEY
DISABLE_TELEMETRY_FOR_APP=false
DISABLE_TELEMETRY_FOR_PROBE=false
DISABLE_TELEMETRY_FOR_RUNNER=false
DISABLE_TELEMETRY_FOR_INGRESS=false
```
इन्हें `config.env` में सेट करें, फिर `npm start` चलाएँ। हर सेवा का अपना स्विच है, और `config.example.env` में हर एक `true` है, इसलिए जब तक किसी सेवा का स्विच `false` नहीं होता, वह कुछ नहीं भेजती।
:::

| स्विच | यह किन Docker Compose सेवाओं पर लागू होता है |
| --- | --- |
| `DISABLE_TELEMETRY_FOR_APP` | `app`, और वे `worker`, `critical-worker` और `telemetry-writer` जिन्हें `docker-compose.scale.yml` जोड़ता है |
| `DISABLE_TELEMETRY_FOR_PROBE` | `probe-1` और `probe-2` |
| `DISABLE_TELEMETRY_FOR_RUNNER` | `global-runner`, जो रनबुक और कोड फ़िक्स चलाता है |
| `DISABLE_TELEMETRY_FOR_INGRESS` | `ingress`, OneUptime के आगे वाला nginx |

OneUptime एंडपॉइंट में `/v1/traces`, `/v1/metrics` और `/v1/logs` ख़ुद जोड़ता है। हेडर के बिना यह कुछ नहीं भेजता: हर हेडर को `name=value` के रूप में लिखें, और कई हेडर को `;` से अलग करें। जो कलेक्टर कोई हेडर नहीं माँगता, जैसे OpenTelemetry Collector, Datadog Agent या Prometheus, उसके लिए हेडर को `none` पर सेट करें। शुरू होते समय, जब OneUptime कुछ नहीं भेजता, तो वह एक चेतावनी लॉग करता है, और कारण बताता है।

### सेटिंग्स

| Docker Compose (`config.env`) | Helm चार्ट | यह क्या करता है |
| --- | --- | --- |
| `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT` | `openTelemetryExporter.endpoint` | ट्रेस, मेट्रिक्स और लॉग कहाँ भेजने हैं, OTLP और HTTP पर |
| `OPENTELEMETRY_EXPORTER_OTLP_HEADERS` | `openTelemetryExporter.headers` | वे हेडर जिनके साथ इन्हें भेजना है, या `none` |
| — | `openTelemetryExporter.existingSecret.name` | आपका एक Secret जिसमें हेडर रहते हैं, ताकि वे किसी पॉड स्पेक में न रहें |
| `OPENTELEMETRY_EXPORTER_OTLP_METRICS_TEMPORALITY` | `openTelemetryExporter.metricsTemporality` | OneUptime प्रोजेक्ट के लिए `delta`; Prometheus और ज़्यादातर दूसरे बैकएंड के लिए खाली, यानी चलते हुए कुल योग |
| `OPENTELEMETRY_TRACES_SAMPLE_RATIO` | `openTelemetryExporter.tracesSampleRatio` | उन अनुरोधों, जॉब और शेड्यूल किए गए रन का हिस्सा जिनके ट्रेस भेजे जाते हैं, `0` से `1` तक |
| `OPENTELEMETRY_PROMETHEUS_PORT` | `metrics.prometheus.port` | Prometheus एंडपॉइंट का पोर्ट: [Prometheus और Grafana](#prometheus-और-grafana) देखें |

## इसे कहाँ भेजें

### कोई OneUptime प्रोजेक्ट

इसे OneUptime Cloud के किसी प्रोजेक्ट को भेजें, एंडपॉइंट के रूप में `https://oneuptime.com/otlp` के साथ, या अपने किसी दूसरे इंस्टॉलेशन के प्रोजेक्ट को। उस प्रोजेक्ट में एक सर्वर [इंजेशन कुंजी](/docs/telemetry/ingestion-keys) बनाएँ, और उसे `x-oneuptime-token=YOUR_INGESTION_KEY` के रूप में भेजें। इसी OneUptime के प्रोजेक्ट के लिए, Admin Dashboard का स्विच आपके लिए प्रोजेक्ट और उसकी कुंजी बना देता है: [इसे इसी OneUptime को भेजें](#इसे-इसी-oneuptime-को-भेजें) देखें।

मेट्रिक्स टेम्पोरैलिटी को `delta` पर सेट करें: प्रोजेक्ट के चार्ट हर स्टेप के पॉइंट जोड़ते हैं, इसलिए वे किसी समय सीमा की गिनती और पर्सेंटाइल सिर्फ़ डेल्टा से ही सटीक पढ़ते हैं। सेवाएँ **टेलीमेट्री** के अंतर्गत दिखती हैं, हर एक अपने नाम से। किसी भी मेट्रिक का चार्ट [मेट्रिक्स एक्सप्लोरर](/docs/telemetry/metrics-explorer) में बनाएँ, या [PromQL](/docs/telemetry/promql) से उसकी क्वेरी करें, जहाँ [नीचे दिए अलर्ट](#शुरुआत-के-लिए-अलर्ट) के नाम जैसे हैं वैसे ही काम करते हैं। सूचना पाने के लिए, एक [मेट्रिक्स मॉनिटर](/docs/monitor/metrics-monitor) बनाएँ जो किसी PromQL एक्सप्रेशन पर नज़र रखे।

### कोई OpenTelemetry Collector

कलेक्टर पोर्ट 4318 पर HTTP के ज़रिए OTLP लेता है, और उसे किसी भी ऐसे बैकएंड को आगे भेज देता है जिस तक उसके एक्सपोर्टर पहुँचते हैं:

```yaml title="otel-collector.yaml"
receivers:
  otlp:
    protocols:
      http:
        endpoint: 0.0.0.0:4318
```

OneUptime के एंडपॉइंट को कलेक्टर पर सेट करें, जैसे `http://otel-collector:4318`, और उसके हेडर को `none` पर।

### Datadog

Datadog Agent अपना रिसीवर चालू होने पर OTLP लेता है। Agent को `DD_OTLP_CONFIG_RECEIVER_PROTOCOLS_HTTP_ENDPOINT=0.0.0.0:4318` के साथ शुरू करें, और लॉग के लिए `DD_LOGS_ENABLED=true` और `DD_OTLP_CONFIG_LOGS_ENABLED=true` के साथ। फिर OneUptime के एंडपॉइंट को Agent पर सेट करें, जैसे `http://datadog-agent:4318`, और उसके हेडर को `none` पर।

### Prometheus और Grafana

Prometheus, OneUptime के मेट्रिक्स दो में से किसी एक तरीके से पढ़ता है:

- **वह उन्हें स्क्रेप करता है।** OneUptime की हर सेवा अपने मेट्रिक्स Prometheus के फ़ॉर्मैट में `/metrics` पर परोसती है, उस पोर्ट पर जिसे `OPENTELEMETRY_PROMETHEUS_PORT` बताता है (Helm चार्ट में `metrics.prometheus`)। चार्ट एक ServiceMonitor, नीचे दिए अलर्ट और एक Grafana डैशबोर्ड जोड़ सकता है। इसके लिए किसी OTLP एंडपॉइंट की ज़रूरत नहीं होती।
- **OneUptime उन्हें भेजता है।** Prometheus 3 को `--web.enable-otlp-receiver` के साथ शुरू करें, और OneUptime के एंडपॉइंट को `http://prometheus:9090/api/v1/otlp` पर, उसके हेडर को `none` पर, और मेट्रिक्स टेम्पोरैलिटी को खाली सेट करें। तब Prometheus हर मेट्रिक की इकाई उसके नाम में जोड़ता है, `http.server.request.duration` के लिए `http_server_request_duration_milliseconds_bucket`, और `1` इकाई वाला गेज `_ratio` पर ख़त्म होता है। उसका `job` लेबल सेवा का नाम होता है। नीचे दिए अलर्ट और डैशबोर्ड स्क्रेप किए गए नाम पढ़ते हैं: इस तरह पढ़ने के लिए हर नाम में इकाई जोड़ें।

स्क्रेप किए गए नाम मेट्रिक्स के ही नाम होते हैं, हर `.` की जगह `_` के साथ। काउंटर `_total` पर ख़त्म होता है, हिस्टोग्राम `_bucket`, `_sum` और `_count` होता है, और इकाई नाम में नहीं होती: `worker.job.count` से `worker_job_count_total` बनता है, और `http.server.request.duration` से `http_server_request_duration_bucket`। हर मेट्रिक के एट्रिब्यूट उसके लेबल होते हैं, उनमें भी `.` की जगह `_` के साथ। `target_info` में सेवा के अपने एट्रिब्यूट होते हैं, जैसे `service_name`। काउंटर और हिस्टोग्राम चलते हुए कुल योग होते हैं, मेट्रिक्स टेम्पोरैलिटी चाहे जो कहे। हर मेट्रिक हर सेवा में अधिकतम 5,000 सीरीज़ रखता है, जैसा OTLP एक्सपोर्ट भी करता है।

यह पोर्ट कभी सार्वजनिक नहीं होता। Helm चार्ट इसे हर वर्कलोड की अपनी एक ClusterIP Service, `<release>-<workload>-metrics`, के ज़रिए परोसता है, जिसे कोई ingress, Gateway route या LoadBalancer नहीं परोसता। Docker Compose इसके लिए कोई पोर्ट प्रकाशित नहीं करता।

#### Kubernetes पर

kube-prometheus-stack के साथ, जिसके Prometheus और Grafana वह ढूँढ लेते हैं जिस पर उसकी रिलीज़ के नाम का लेबल लगा हो:

```yaml
metrics:
  serviceMonitor:
    enabled: true
    labels:
      release: kube-prometheus-stack
  prometheusRule:
    enabled: true
    labels:
      release: kube-prometheus-stack
  grafanaDashboard:
    enabled: true
```

- `serviceMonitor` एक ServiceMonitor, `<release>-metrics`, जोड़ता है, जो `app`, `worker`, `critical-worker`, `telemetry-writer`, `ingest` और प्रोब के पॉड को स्क्रेप करता है, यानी हर वह वर्कलोड जो चालू है और टेलीमेट्री भेजता है। यह मेट्रिक्स पोर्ट को भी चालू करता है।
- `prometheusRule` [नीचे दिए अलर्ट](#शुरुआत-के-लिए-अलर्ट) को एक PrometheusRule, `<release>-metrics`, के रूप में जोड़ता है।
- `grafanaDashboard` एक ConfigMap, `<release>-grafana-dashboard`, जोड़ता है, जिस पर `grafana_dashboard: "1"` लेबल होता है, और जिसे Grafana का साइडकार लोड करता है। `metrics.grafanaDashboard.namespace` इसे रिलीज़ के नेमस्पेस के बजाय Grafana के नेमस्पेस में रखता है।

डिफ़ॉल्ट रूप से हर एक बंद होता है। ServiceMonitor और PrometheusRule सिर्फ़ वहीं बनते हैं जहाँ क्लस्टर में Prometheus Operator के CRD हों; बाकी जगह `helm install` फिर भी सफल होता है, और उसके नोट्स बताते हैं कि क्या छोड़ा गया। अगर आप इसके बजाय अपना स्क्रेप कॉन्फ़िगरेशन इस्तेमाल करते हैं, तो सिर्फ़ `metrics.prometheus.enabled: true` सेट करें, और `<release>-<workload>-metrics` Services का पोर्ट `metrics` स्क्रेप करें।

#### Docker Compose पर

`config.env` में पोर्ट चुनें, फिर app की टेलीमेट्री चालू करें:

```bash
OPENTELEMETRY_PROMETHEUS_PORT=9464
DISABLE_TELEMETRY_FOR_APP=false
```

`npm start` चलाएँ। पोर्ट प्रकाशित नहीं होता: Prometheus को OneUptime के Docker नेटवर्क पर चलाएँ, और सेवा को उसके नाम से स्क्रेप करें। `docker-compose.scale.yml` के `worker`, `critical-worker` और `telemetry-writer` अपने मेट्रिक्स इसी पोर्ट पर परोसते हैं।

```yaml title="prometheus.yml"
scrape_configs:
  - job_name: oneuptime-app
    static_configs:
      - targets: ["app:9464"]
  - job_name: oneuptime-worker
    dns_sd_configs:
      - names: ["worker"]
        type: A
        port: 9464
```

प्रोब सर्वर का अपना नेटवर्क साझा करते हैं, इसलिए हर प्रोब अपने मेट्रिक्स केवल `127.0.0.1` पर, अपने अलग पोर्ट पर देता है: `GLOBAL_PROBE_1_PROMETHEUS_PORT` सेट करें, और दूसरे प्रोब के लिए `GLOBAL_PROBE_2_PROMETHEUS_PORT`, और उनकी टेलीमेट्री चालू करने के लिए `DISABLE_TELEMETRY_FOR_PROBE=false` सेट करें। उसी सर्वर पर चलने वाला Prometheus उन पोर्ट पर `127.0.0.1` को स्क्रैप करता है।

#### Grafana डैशबोर्ड

चार्ट का डैशबोर्ड, OneUptime रिपॉज़िटरी में `HelmChart/Public/oneuptime/files/grafana-dashboard.json`, किसी भी Grafana में आयात हो जाता है: **Dashboards** खोलें, **New** और फिर **Import** पर क्लिक करें, और इसे पेस्ट करें। यह उस Prometheus डेटा सोर्स के बारे में पूछता है जो OneUptime को स्क्रेप करता है, और इसमें अनुरोधों, जॉब और क्यू, प्रोसेस, डेटाबेस, टेलीमेट्री इंजेस्ट और सूचनाओं की एक-एक पंक्ति है। इसके पैनल इन क्वेरी से शुरू होते हैं:

```text title="PromQL"
# Requests per second
sum by (job) (rate(http_server_request_count_total[5m]))

# Share of 5xx answers
sum by (job) (rate(http_server_request_count_total{status_class="5xx"}[5m])) / sum by (job) (rate(http_server_request_count_total[5m]))

# Request duration (p95)
histogram_quantile(0.95, sum by (job, le) (rate(http_server_request_duration_bucket[5m])))

# Jobs waiting, by queue
max by (messaging_destination_name) (queue_size{state="waiting"})

# Wait before a job starts (p95), by queue
histogram_quantile(0.95, sum by (messaging_destination_name, le) (rate(worker_job_wait_duration_bucket[5m])))

# Failed scheduled runs
sum by (job, cron_job) (increase(oneuptime_cron_run_count_total{outcome="error"}[5m])) > 0

# Event-loop lag (p99)
max by (pod) (process_runtime_nodejs_eventloop_lag{quantile="p99"})

# Queries waiting for a connection
max by (pod, db_pool_role) (db_client_connection_count{state="pending"})

# Records ingested per second
sum by (telemetry_signal) (rate(telemetry_ingest_records_total[5m]))

# Failed notifications, by channel and provider
sum by (notification_channel, notification_provider) (increase(notification_send_count_total{outcome="failure"}[5m])) > 0
```

## शुरुआत के लिए अलर्ट

सात अलर्ट जो ज़्यादातर इंस्टॉलेशन चाहते हैं, उन थ्रेशोल्ड के साथ जो Helm चार्ट का PrometheusRule इस्तेमाल करता है। हर क्वेरी स्क्रेप किए गए नाम पढ़ती है। नेमस्पेस `oneuptime` में `oneuptime` नाम की रिलीज़ के लिए, चार्ट हर सिलेक्टर में `namespace="oneuptime", job=~"oneuptime-.+-metrics"` रखता है, ताकि वे सिर्फ़ उसी रिलीज़ के पॉड पढ़ें। अपने ख़ुद के Prometheus के साथ, उसकी जगह अपने OneUptime स्क्रेप जॉब का सिलेक्टर रखें, जैसे `job=~"oneuptime-.+"`।

OneUptime प्रोजेक्ट में, एक [मेट्रिक्स मॉनिटर](/docs/monitor/metrics-monitor) बनाएँ जो एक्सप्रेशन पर नज़र रखे, सिलेक्टर हटाकर, और उसकी तुलना को **कब अलर्ट करें** में ले जाकर।

### OneUptimeCriticalJobFailing

`WorkerCritical` क्यू का कोई जॉब 15 मिनट में 3 या उससे ज़्यादा बार विफल हुआ या उसका समय समाप्त हो गया। वह क्यू ऑन-कॉल पेजिंग, एस्केलेशन, और हार्टबीट, ऑनलाइन-स्थिति और SLA जाँच चलाती है, इसलिए हो सकता है कि पेज और घटनाएं न जाएँ। यह 5 मिनट बाद, critical गंभीरता के साथ, सक्रिय होता है।

```text title="PromQL"
sum by (namespace, messaging_operation_name) (
  increase(worker_job_count_total{namespace="oneuptime", job=~"oneuptime-.+-metrics", messaging_destination_name="WorkerCritical", outcome=~"failure|timeout"}[15m])
) >= 3
```

जॉब की त्रुटियाँ worker के लॉग में, जॉब के नाम के अंतर्गत होती हैं, या, जहाँ critical worker यह क्यू लेते हैं, वहाँ उनके लॉग में।

### OneUptimeCronFailing

कोई शेड्यूल किया गया जॉब 15 मिनट में 3 या उससे ज़्यादा बार विफल हुआ। प्रोब में, ये जॉब वे मॉनिटर लाते हैं जिन्हें वह जाँचता है, और बताते हैं कि वह चालू है। यह 5 मिनट बाद सक्रिय होता है।

```text title="PromQL"
sum by (namespace, job, cron_job) (
  increase(oneuptime_cron_run_count_total{namespace="oneuptime", job=~"oneuptime-.+-metrics", outcome="error"}[15m])
) >= 3
```

जॉब की त्रुटियाँ उस सेवा के लॉग में होती हैं जो उसे चलाती है।

### OneUptimeQueueBacklogGrowing

किसी क्यू में 1,000 से ज़्यादा जॉब प्रतीक्षा कर रहे हैं, और 30 मिनट पहले से ज़्यादा: worker उन्हें उतनी तेज़ी से नहीं लेते जितनी तेज़ी से वे आते हैं। यह 15 मिनट बाद सक्रिय होता है।

```text title="PromQL"
max by (namespace, messaging_destination_name) (
  queue_size{namespace="oneuptime", job=~"oneuptime-.+-metrics", state="waiting"}
) > 1000
and
(
  max by (namespace, messaging_destination_name) (
    queue_size{namespace="oneuptime", job=~"oneuptime-.+-metrics", state="waiting"}
  )
  -
  max by (namespace, messaging_destination_name) (
    queue_size{namespace="oneuptime", job=~"oneuptime-.+-metrics", state="waiting"} offset 30m
  )
) > 0
```

और worker जोड़ें, या worker के ट्रेस में धीमा जॉब ढूँढें: `worker.job.duration` और `worker.job.wait.duration` दिखाते हैं कि वह किस क्यू में है।

### OneUptimeEventLoopLagHigh

किसी प्रोसेस का इवेंट लूप 10 मिनट तक 500 ms से ज़्यादा देर से चला (p99): उस प्रोसेस का हर अनुरोध, जॉब और टाइमर उतनी ही देर प्रतीक्षा करता है। ऐसा पॉड को थ्रॉटल करने वाली CPU सीमा से होता है, या किसी ऐसे लंबे काम से जो कभी रुककर दूसरों को मौका नहीं देता।

```text title="PromQL"
max by (namespace, job, pod) (
  process_runtime_nodejs_eventloop_lag{namespace="oneuptime", job=~"oneuptime-.+-metrics", quantile="p99"}
) > 500
```

लैग की हर रीडिंग पिछली रीडिंग के बाद के समय को कवर करती है। जब OTLP एक्सपोर्ट और Prometheus एंडपॉइंट दोनों चालू हों, तो वे बारी-बारी से पढ़ते हैं, इसलिए हर एक समय का कुछ ही हिस्सा देखता है, और कोई छोटा उछाल उनमें से सिर्फ़ एक में दिख सकता है।

### OneUptimeDatabaseConnectionsWaiting

किसी प्रोसेस की क्वेरी 10 मिनट तक PostgreSQL कनेक्शन की प्रतीक्षा करती रहीं: उसका पूल भरा हुआ है।

```text title="PromQL"
max by (namespace, job, pod, db_pool_role) (
  db_client_connection_count{namespace="oneuptime", job=~"oneuptime-.+-metrics", state="pending"}
) > 0
```

`db.client.operation.duration` और ट्रेस में धीमी क्वेरी ढूँढें, या PostgreSQL जितनी अनुमति देता है उसके भीतर, पूल को ज़्यादा कनेक्शन दें।

### OneUptimeServerErrors

10 मिनट तक, किसी सेवा ने 5 मिनट में जिन अनुरोधों का जवाब दिया उनमें से 5% से ज़्यादा 5xx त्रुटियाँ थीं, जबकि वह हर 10 सेकंड में एक से ज़्यादा अनुरोध का जवाब दे रही थी।

```text title="PromQL"
(
  sum by (namespace, job) (
    rate(http_server_request_count_total{namespace="oneuptime", job=~"oneuptime-.+-metrics", status_class="5xx"}[5m])
  )
  /
  sum by (namespace, job) (
    rate(http_server_request_count_total{namespace="oneuptime", job=~"oneuptime-.+-metrics"}[5m])
  )
) > 0.05
and
sum by (namespace, job) (
  rate(http_server_request_count_total{namespace="oneuptime", job=~"oneuptime-.+-metrics"}[5m])
) > 0.1
```

त्रुटियों के कारण सेवा के लॉग और ट्रेस में होते हैं। `http.route` बताता है कि कौन-सा रूट उनका जवाब देता है।

### OneUptimeMetricsDown

Prometheus 5 मिनट तक किसी OneUptime पॉड को स्क्रेप नहीं कर सका: वह बंद है, रीस्टार्ट हो रहा है, या अपने मेट्रिक्स नहीं परोस रहा, और इस बीच दूसरे अलर्ट उसे नहीं देख सकते।

```text title="PromQL"
up{namespace="oneuptime", job=~"oneuptime-.+-metrics"} == 0
```

यह `up` पढ़ता है, जिसे Prometheus हर स्क्रेप के लिए दर्ज करता है, इसलिए OneUptime प्रोजेक्ट में ऐसी कोई सीरीज़ नहीं होती। वहाँ, मेट्रिक्स आना बंद होने पर किसी मॉनिटर से अलर्ट करवाएँ, और हार्टबीट से OneUptime पर बाहर से नज़र रखें।

## मेट्रिक्स

हर वह मेट्रिक जो OneUptime अपने बारे में दर्ज करता है, इस हिसाब से कि वह क्या मापता है। नाम OpenTelemetry के हैं; स्क्रेप करने पर `.` की जगह `_` होता है, जैसा [Prometheus और Grafana](#prometheus-और-grafana) में है। काउंटर सिर्फ़ बढ़ता है: उसकी दर पढ़ें। हिस्टोग्राम मानों को बकेट में गिनता है: उसके पर्सेंटाइल पढ़ें। गेज, और अप-डाउन काउंटर, कोई मान है जैसा वह अभी है; Prometheus के फ़ॉर्मैट में, अप-डाउन काउंटर एक गेज होता है।

हर एट्रिब्यूट कुछ गिने-चुने मानों में से एक रखता है, जैसे किसी क्यू का नाम या किसी रूट का पैटर्न, कभी कोई व्यक्ति या रिकॉर्ड नहीं। अपवाद हैं `oneuptime.telemetry.ingest.dropped.count`, जो प्रोजेक्ट और ड्रॉप फ़िल्टर का नाम बताता है, और सूचना मेट्रिक्स, जो किसी कस्टम चैनल का नाम बताते हैं। हर मेट्रिक में सेवा के अपने एट्रिब्यूट भी होते हैं: `service.name`, और Kubernetes पर उसका पॉड, नेमस्पेस और नोड।

कोई मेट्रिक तब दिखता है जब OneUptime उसे पहली बार दर्ज करता है: प्रोब का मेट्रिक सिर्फ़ प्रोब में, और जॉब का मेट्रिक तब जब कोई जॉब चलता है।

This release records the tables of HTTP requests; background jobs and queues; scheduled jobs; Valkey, caches and locks; health checks, logs and faults; telemetry ingestion; probes; notifications and on-call; live updates; workflows, runbooks, the runner and AI; and sign-ins, limits, billing and integrations, but for what the note above each leaves out. It does not record the other tables yet, so their metrics, and the panels and alerts that read them, stay empty: databases. The Node.js processes table is the Node.js server's: a Rust server has no event loop or JavaScript heap to measure, so `OneUptimeEventLoopLagHigh` never fires.

### HTTP अनुरोध

हर वह अनुरोध जिसका जवाब OneUptime सर्वर देता है, और हर वह अनुरोध जो वह किसी दूसरे सर्वर को भेजता है। `http.route` रूट का पैटर्न है, जैसे `/api/monitor/:id`, या उस अनुरोध के लिए `unmatched` जिसे किसी रूट ने नहीं लिया: पता ख़ुद कभी नहीं। This release records the requests a server answers, and not yet those it makes to other servers: `http.client.request.count` and `http.client.request.duration`.

| मेट्रिक | प्रकार | इकाई | एट्रिब्यूट | यह क्या मापता है |
| --- | --- | --- | --- | --- |
| `http.server.request.count` | काउंटर | `1` | `http.request.method`, `http.route`, `http.response.status_code`, `status_class` | जवाब दिए गए अनुरोध |
| `http.server.request.duration` | हिस्टोग्राम | `ms` | `http.request.method`, `http.route`, `http.response.status_code`, `status_class` | हर अनुरोध का जवाब देने में कितना समय लगा |
| `http.server.active_requests` | अप-डाउन काउंटर | `1` | `http.request.method` | वे अनुरोध जिनका अभी जवाब दिया जा रहा है |
| `http.server.request.body.size` | हिस्टोग्राम | `By` | `http.request.method`, `http.route` | हर अनुरोध की बॉडी का आकार |
| `http.server.response.body.size` | हिस्टोग्राम | `By` | `http.request.method`, `http.route`, `status_class` | हर जवाब की बॉडी का आकार |
| `http.client.request.count` | काउंटर | `1` | `http.request.method`, `http.response.status_code`, `http.response.status_class`, `http.client.target`, `http.client.library` | OneUptime ने दूसरे सर्वर को जो अनुरोध भेजे: `http.client.target` उसकी अपनी सेवाओं के लिए `internal` है, बाकी के लिए `external` |
| `http.client.request.duration` | हिस्टोग्राम | `ms` | `http.request.method`, `http.response.status_class`, `http.client.target`, `http.client.library` | उनमें से हर अनुरोध में कितना समय लगा |

### बैकग्राउंड जॉब और क्यू

वे जॉब जिन्हें OneUptime PostgreSQL में क्यू में डालता है और बैकग्राउंड में चलाता है: टेलीमेट्री इंजेशन, सूचनाएँ, ऑन-कॉल पेजिंग, मॉनिटर के नतीजे और बाकी। `messaging.destination.name` क्यू है, और `messaging.operation.name` जॉब।

| मेट्रिक | प्रकार | इकाई | एट्रिब्यूट | यह क्या मापता है |
| --- | --- | --- | --- | --- |
| `worker.job.count` | काउंटर | `1` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name`, `outcome` | चलाए गए जॉब, `outcome` के हिसाब से: `success`, `failure`, `timeout`, या उस जॉब के लिए `delayed` जिसे बाद में चलाने के लिए उसकी क्यू में वापस रखा गया |
| `worker.job.duration` | हिस्टोग्राम | `ms` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name`, `outcome` | हर जॉब कितनी देर चला |
| `worker.job.active` | अप-डाउन काउंटर | `1` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name` | अभी चल रहे जॉब |
| `worker.job.wait.duration` | हिस्टोग्राम | `ms` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name` | किसी worker के उसे शुरू करने से पहले हर जॉब ने अपनी क्यू में कितनी देर प्रतीक्षा की |
| `worker.job.retry.count` | काउंटर | `1` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name` | विफल प्रयास के बाद फिर से शुरू किए गए जॉब |
| `worker.job.stalled.count` | काउंटर | `1` | `messaging.system`, `messaging.destination.name` | वे जॉब जिनके worker ने उनके पूरा होने से पहले उनका लॉक रिन्यू करना बंद कर दिया |
| `worker.error.count` | काउंटर | `1` | `messaging.system`, `messaging.destination.name` | किसी क्यू के worker की अपनी त्रुटियाँ, जैसे PostgreSQL से कनेक्शन टूट जाना |
| `queue.enqueue.count` | काउंटर | `1` | `messaging.system`, `messaging.destination.name`, `outcome` | क्यू में जोड़े गए जॉब, `outcome` के हिसाब से: `enqueued`, `deduplicated`, या उस जॉब के लिए `error` जिसे जोड़ा नहीं जा सका, जैसे वह जॉब जिसे क्यू वाले Valkey के उपलब्ध न रहने के दौरान अस्वीकार किया गया |
| `queue.size` | गेज | `1` | `messaging.system`, `messaging.destination.name`, `state` | अभी हर क्यू में मौजूद जॉब, `state` के हिसाब से: `waiting`, `active`, `delayed`, `failed` और बाकी |

### शेड्यूल किए गए जॉब

वे जॉब जिन्हें OneUptime एक शेड्यूल पर चलाता है, जैसे प्रोब का अपने मॉनिटर लाना, या पुराने डेटा की सफ़ाई। `cron.job` जॉब का नाम है।

| मेट्रिक | प्रकार | इकाई | एट्रिब्यूट | यह क्या मापता है |
| --- | --- | --- | --- | --- |
| `oneuptime.cron.run.count` | काउंटर | `1` | `cron.job`, `cron.runner`, `outcome` | रन, `outcome` के हिसाब से: `success`, `error` या `skipped` |
| `oneuptime.cron.run.duration` | हिस्टोग्राम | `ms` | `cron.job`, `cron.runner`, `outcome` | हर रन में कितना समय लगा |
| `oneuptime.cron.skipped.count` | काउंटर | `1` | `cron.job`, `reason` | छोड़े गए रन, जैसे जब पिछले रन के पास अब भी जॉब का लॉक था |

### डेटाबेस

OneUptime के अपने PostgreSQL, ClickHouse और Valkey। `db.system.name` डेटाबेस का नाम बताता है, और `db.pool.role` PostgreSQL पूल का: `primary` या `replica`।

| मेट्रिक | प्रकार | इकाई | एट्रिब्यूट | यह क्या मापता है |
| --- | --- | --- | --- | --- |
| `db.client.operation.count` | काउंटर | `1` | `db.system.name`, `db.operation.name`, `db.pool.role`, `outcome` | चलाई गई क्वेरी और कमांड |
| `db.client.operation.duration` | हिस्टोग्राम | `ms` | `db.system.name`, `db.operation.name`, `db.pool.role`, `outcome` | हर एक में कितना समय लगा |
| `db.client.error.count` | काउंटर | `1` | `db.system.name`, `db.operation.name`, `db.pool.role`, `error.type` | विफल हुई क्वेरी और पूल ऑपरेशन, `error.type` के हिसाब से |
| `db.client.slow_query.count` | काउंटर | `1` | `db.system.name`, `cause` | धीमी क्वेरी की सीमा से धीमी क्वेरी, `cause` के हिसाब से: `database`, या प्रोसेस का अपना `event_loop` |
| `db.client.lock_contention.count` | काउंटर | `1` | `db.system.name`, `db.response.status_code` | PostgreSQL लॉक टाइमआउट (55P03) और डेडलॉक (40P01) |
| `db.client.timeout.count` | काउंटर | `1` | `db.system.name`, `reason` | वे क्वेरी, और कनेक्शन की प्रतीक्षाएँ, जिनका समय समाप्त हो गया |
| `db.client.connection.count` | गेज | `1` | `db.system.name`, `db.pool.role`, `state` | हर पूल के PostgreSQL कनेक्शन, `state` के हिसाब से: `used`, `idle`, या कनेक्शन की प्रतीक्षा कर रही क्वेरी के लिए `pending` |
| `oneuptime.db.read_replica.read.count` | काउंटर | `1` | `db.system.name`, `outcome` | वे रीड जिन्हें रीड रेप्लिका ने परोसा, या जो प्राइमरी पर ही रहे, `outcome` के हिसाब से |
| `oneuptime.db.queue_job_connections.running` | गेज | `1` | — | वे PostgreSQL कनेक्शन जो बैकग्राउंड जॉब अभी पूल के अपने हिस्से में से रखे हुए हैं |
| `oneuptime.db.queue_job_connections.waiting` | गेज | `1` | — | अभी अपने हिस्से के PostgreSQL कनेक्शन की प्रतीक्षा कर रहे बैकग्राउंड जॉब |

### Valkey, कैश और लॉक

This release records the reconnections to Valkey and whether it is connected, the lookups of the cache every server shares, and the locks and permits, and not yet the in-memory caches' lookups and `oneuptime.cache.eviction.count`. `oneuptime.cache.rule_set.generation.count` stays empty: a Rust server keeps no project's rules between the incidents and alerts it creates, reading them each time, so no generation of them starts.

| मेट्रिक | प्रकार | इकाई | एट्रिब्यूट | यह क्या मापता है |
| --- | --- | --- | --- | --- |
| `oneuptime.redis.reconnect.count` | काउंटर | `1` | `redis.client` | Valkey से दोबारा कनेक्शन, `redis.client` के हिसाब से: `primary`, क्यू के लिए `bullmq`, किसी क्यू जॉब के बाहर जोड़े गए जॉब के लिए `bullmq-fail-fast`, जो क्यू वाला Valkey न होने पर अस्वीकार कर दिए जाते हैं, या `job-data` उस डेटा के लिए जिसे क्यू में रखे जॉब एक अलग क्यू Valkey से पढ़ते हैं |
| `oneuptime.redis.connected` | गेज | `1` | `redis.client` | `1` जब तक क्लाइंट Valkey से कनेक्टेड है, `0` जब तक नहीं है |
| `oneuptime.cache.request.count` | काउंटर | `1` | `cache.tier`, `outcome` | कैश लुकअप, `cache.tier` और `outcome` के हिसाब से: `hit`, `miss` या `error` |
| `oneuptime.cache.eviction.count` | काउंटर | `1` | `cache.tier`, `reason` | वे एंट्री जिन्हें किसी इन-मेमोरी कैश ने हटा दिया या लेने से मना कर दिया, `reason` के हिसाब से |
| `oneuptime.cache.rule_set.generation.count` | काउंटर | `1` | `scope`, `cause` | कितनी बार प्रोजेक्ट के सहेजे गए नियम बदले, जिससे हर प्रोसेस ने उन्हें फिर से पढ़ा |
| `oneuptime.semaphore.acquire.count` | काउंटर | `1` | `semaphore.kind`, `semaphore.namespace`, `outcome` | Valkey के ज़रिए साझा किए गए किसी लॉक या परमिट को लेने के प्रयास, `outcome` के हिसाब से |
| `oneuptime.semaphore.acquire.duration` | हिस्टोग्राम | `ms` | `semaphore.kind`, `semaphore.namespace`, `outcome` | हर प्रयास में कितना समय लगा |
| `oneuptime.semaphore.lock_lost.count` | काउंटर | `1` | `semaphore.kind`, `semaphore.namespace` | वे लॉक और परमिट जो छोड़े जाने से पहले ही खो गए |

### Node.js प्रोसेस

OneUptime की हर प्रोसेस इन्हें दर्ज करती है। Prometheus फ़ॉर्मैट में, `process.runtime.nodejs.eventloop.lag` के पास अपने किसी एट्रिब्यूट के बजाय एक `quantile` लेबल होता है: `mean`, `p99` या `max`।

| मेट्रिक | प्रकार | इकाई | एट्रिब्यूट | यह क्या मापता है |
| --- | --- | --- | --- | --- |
| `process.runtime.nodejs.eventloop.lag` | गेज | `ms` | `quantile` | पिछली रीडिंग के बाद से, इवेंट लूप ने नियत काम कितनी देर से चलाया: OneUptime के धीमा होने पर पढ़ने वाला पहला आँकड़ा |
| `process.runtime.nodejs.eventloop.utilization` | गेज | `1` | — | पिछली रीडिंग के बाद से इवेंट लूप कितने समय व्यस्त रहा, उसका हिस्सा, 0 से 1 तक |
| `process.runtime.nodejs.cpu.utilization` | गेज | `1` | — | पिछली रीडिंग के बाद से प्रोसेस ने एक CPU कोर का कितना हिस्सा इस्तेमाल किया; कई कोर पर 1 से ऊपर |
| `process.runtime.nodejs.memory.heap.used` | गेज | `By` | — | इस्तेमाल में JavaScript हीप |
| `process.runtime.nodejs.memory.heap.total` | गेज | `By` | — | आवंटित JavaScript हीप |
| `process.runtime.nodejs.memory.heap.limit` | गेज | `By` | — | प्रोसेस अधिकतम कितना हीप इस्तेमाल कर सकती है |
| `process.runtime.nodejs.memory.heap.utilization` | गेज | `1` | — | इस्तेमाल में हीप, उस सीमा के हिस्से के रूप में, 0 से 1 तक |
| `process.runtime.nodejs.memory.rss` | गेज | `By` | — | प्रोसेस के पास मौजूद पूरी मेमोरी |
| `process.runtime.nodejs.memory.external` | गेज | `By` | — | हीप के बाहर के उन ऑब्जेक्ट की मेमोरी जिन्हें JavaScript ऑब्जेक्ट रखते हैं |
| `process.runtime.nodejs.memory.array_buffers` | गेज | `By` | — | बफ़र की मेमोरी, Node.js के अपने बफ़र समेत |
| `process.runtime.nodejs.gc.duration` | हिस्टोग्राम | `ms` | `gc.type` | हर गार्बेज कलेक्शन ने प्रोसेस को कितनी देर रोका, `gc.type` के हिसाब से |
| `process.runtime.nodejs.active_resources` | गेज | `1` | — | प्रोसेस को चालू रखने वाले हैंडल और अनुरोध: सॉकेट, टाइमर, फ़ाइलें |
| `process.runtime.nodejs.uptime` | गेज | `s` | — | प्रोसेस कितनी देर से चल रही है |

### स्वास्थ्य जाँच, लॉग और फ़ॉल्ट

This release records the answers to the status checks and the lines OneUptime logs, and not yet the errors it met: `oneuptime.fault.count`. It sends no log lines over OTLP yet, so it records none of `otel.sdk.processor.log.processed`, `otel.sdk.processor.log.queue.size` and `otel.sdk.processor.log.queue.capacity`.

| मेट्रिक | प्रकार | इकाई | एट्रिब्यूट | यह क्या मापता है |
| --- | --- | --- | --- | --- |
| `status.check.success` | काउंटर | `1` | — | `/status` के जवाब |
| `status.ready.success` | काउंटर | `1` | — | `/status/ready` के वे जवाब जिन्होंने कहा कि तैयार है |
| `status.ready.failed` | काउंटर | `1` | — | `/status/ready` के वे जवाब जिन्होंने कहा कि तैयार नहीं है |
| `status.live.success` | काउंटर | `1` | — | `/status/live` के वे जवाब जिन्होंने कहा कि चालू है |
| `status.live.failed` | काउंटर | `1` | — | `/status/live` के वे जवाब जिन्होंने कहा कि चालू नहीं है |
| `status.dependency.check.count` | काउंटर | `1` | `dependency`, `outcome` | `/status/database`, `/status/analytics-database` और `/status/global-cache` के जवाब, `dependency` और `outcome` के हिसाब से |
| `oneuptime.log.count` | काउंटर | `1` | `severity` | OneUptime ने जो पंक्तियाँ लॉग कीं, `severity` के हिसाब से |
| `oneuptime.fault.count` | काउंटर | `1` | `error.class`, `error.type` | OneUptime को मिली त्रुटियाँ, `error.class` और `error.type` के हिसाब से, उनमें वे भी शामिल हैं जिन्हें उसकी "समस्याएं" सूची से बाहर रखा गया |
| `otel.sdk.processor.log.processed` | काउंटर | `1` | `error.type` | OTLP पर भेजी गई लॉग पंक्तियाँ; खोई गई पंक्तियों के लिए `error.type` में `queue_full` या `export_failed` होता है |
| `otel.sdk.processor.log.queue.size` | गेज | `1` | — | भेजे जाने की प्रतीक्षा कर रही लॉग पंक्तियाँ |
| `otel.sdk.processor.log.queue.capacity` | गेज | `1` | — | नई पंक्तियाँ छोड़ने से पहले वह क्यू अधिकतम कितनी पंक्तियाँ रखती है |

### टेलीमेट्री इंजेशन

वे लॉग, मेट्रिक्स, ट्रेस और बाकी जो OneUptime अपने प्रोजेक्ट के लिए लेता है। `telemetry.signal` उसका प्रकार है, जैसे `logs` या `traces`, और `telemetry.surface` यह कि वह कैसे आया: OTLP, कोई संगत एंडपॉइंट, कोई अपलोड। This release records the requests each route and protocol takes in, the MQTT clients connected, the records kept and dropped, the rows written to ClickHouse, the batches the write-ahead log hands on and what it holds, and the telemetry writer's work; decoded sizes are those of OTLP's own payloads, over HTTP and gRPC. Of the requests and batches refused, it counts those refused for their key, a budget or the telemetry queue, those over OTLP's size, the publishes MQTT drops, those answered while ingestion is switched off and the batches ClickHouse refuses once they were taken in. The rows waiting to be written are those still in memory: once in the write-ahead log on disk, they are counted in the bytes waiting until ClickHouse has them. A Rust server decodes each payload while it answers its request and keeps none waiting in a queue, so it records none of `oneuptime.telemetry.body_store.operation.count`, `oneuptime.telemetry.body_store.operation.duration`, `oneuptime.telemetry.body_store.bytes`, `oneuptime.telemetry.decode_budget.wait.duration`, `oneuptime.telemetry.decode_budget.inflight_bytes` and `oneuptime.telemetry.decode_budget.waiting`. It refuses a write when its buffer is full rather than holding it, so it records no `oneuptime.telemetry.fanin.capacity_waiters`, and it keeps no address or user a scrub rule hid for Security Events, so it records neither `oneuptime.security.address_vault.write.count` nor `oneuptime.security.user_vault.write.count`.

| मेट्रिक | प्रकार | इकाई | एट्रिब्यूट | यह क्या मापता है |
| --- | --- | --- | --- | --- |
| `telemetry.ingest.request.count` | काउंटर | `1` | `telemetry.signal`, `telemetry.surface`, `outcome`, `drop.reason` | इंजेशन अनुरोध, `outcome` के हिसाब से: `accepted`, `rejected` या `error` |
| `telemetry.ingest.request.duration` | हिस्टोग्राम | `ms` | `telemetry.signal`, `telemetry.surface`, `outcome` | हर अनुरोध का जवाब देने में कितना समय लगा |
| `telemetry.ingest.request.payload.size` | हिस्टोग्राम | `By` | `telemetry.signal`, `telemetry.surface` | हर अनुरोध की बॉडी का आकार, जैसी वह आई, डीकंप्रेस होने से पहले |
| `telemetry.ingest.bytes` | काउंटर | `By` | `telemetry.signal`, `telemetry.surface` | प्राप्त बाइट, डीकंप्रेस होने से पहले |
| `telemetry.ingest.decoded.bytes` | काउंटर | `By` | `telemetry.signal` | पढ़े गए बाइट, डीकंप्रेस और डिकोड होने के बाद |
| `telemetry.ingest.decoded.size` | हिस्टोग्राम | `By` | `telemetry.signal` | हर पेलोड का आकार, डीकंप्रेस और डिकोड होने के बाद |
| `telemetry.ingest.records` | काउंटर | `1` | `telemetry.signal` | लिए गए रिकॉर्ड: लॉग पंक्तियाँ, स्पैन, मेट्रिक पॉइंट और बाकी |
| `telemetry.ingest.persisted.rows` | काउंटर | `1` | `db.collection.name` | ClickHouse में लिखी गई पंक्तियाँ, `db.collection.name`, यानी टेबल, के हिसाब से |
| `telemetry.ingest.persisted.bytes` | काउंटर | `By` | `db.collection.name` | ClickHouse में लिखे गए बाइट |
| `telemetry.ingest.rejected.count` | काउंटर | `1` | `telemetry.signal`, `telemetry.surface`, `reason` | संग्रहीत होने से पहले अस्वीकार किए गए, लोड घटाने के लिए हटाए गए या छोड़े गए अनुरोध और बैच, `reason` के हिसाब से |
| `oneuptime.telemetry.ingest.dropped.count` | काउंटर | `1` | `telemetry.signal`, `oneuptime.drop_filter.action`, `oneuptime.project.id`, `oneuptime.drop_filter.id` | किसी प्रोजेक्ट के ड्रॉप फ़िल्टर ने जो रिकॉर्ड हटाए, प्रोजेक्ट और फ़िल्टर के हिसाब से: हर उस फ़िल्टर के लिए एक सीरीज़ जो कुछ हटाता है |
| `oneuptime.telemetry.mqtt.active_connections` | अप-डाउन काउंटर | `1` | — | अभी कनेक्टेड MQTT क्लाइंट |
| `oneuptime.telemetry.fanin.flush.count` | काउंटर | `1` | `db.collection.name`, `outcome` | ClickHouse में लिखे गए, या टेलीमेट्री राइटर को सौंपे गए बैच, `outcome` के हिसाब से |
| `oneuptime.telemetry.fanin.flush.duration` | हिस्टोग्राम | `ms` | `db.collection.name`, `outcome` | हर बैच को लिखने में कितना समय लगा |
| `oneuptime.telemetry.fanin.batch.rows` | हिस्टोग्राम | `1` | `db.collection.name` | हर बैच में पंक्तियाँ |
| `oneuptime.telemetry.fanin.batch.bytes` | हिस्टोग्राम | `By` | `db.collection.name` | हर बैच का आकार |
| `oneuptime.telemetry.fanin.retry.count` | काउंटर | `1` | `db.collection.name`, `oneuptime.fanin.held` | किसी अस्थायी विफलता के बाद फिर से लिखे गए बैच |
| `oneuptime.telemetry.fanin.too_many_partitions.rows` | काउंटर | `1` | `db.collection.name` | वे पंक्तियाँ जिन्हें ClickHouse ने बहुत ज़्यादा पार्टिशन में पड़ने के कारण अस्वीकार किया, और जिन्हें फिर एक-एक करके लिखा गया |
| `oneuptime.telemetry.fanin.buffered_rows` | गेज | `1` | `db.collection.name` | अभी लिखे जाने की प्रतीक्षा कर रही पंक्तियाँ |
| `oneuptime.telemetry.fanin.pending_bytes` | गेज | `By` | — | अभी प्रतीक्षा कर रहे, या लिखे जा रहे बाइट |
| `oneuptime.telemetry.fanin.active_inserts` | गेज | `1` | — | अभी लिखे जा रहे बैच |
| `oneuptime.telemetry.fanin.capacity_waiters` | गेज | `1` | — | बफ़र में जगह के लिए अभी प्रतीक्षा कर रहे राइट |
| `oneuptime.telemetry.writer.request.count` | काउंटर | `1` | `db.collection.name`, `outcome` | टेलीमेट्री राइटर ने जो बैच लिए, `outcome` के हिसाब से |
| `oneuptime.telemetry.writer.request.duration` | हिस्टोग्राम | `ms` | `db.collection.name`, `outcome` | उसे हर एक में कितना समय लगा |
| `oneuptime.telemetry.writer.shed.count` | काउंटर | `1` | — | वे बैच जिन्हें टेलीमेट्री राइटर ने भरा होने के कारण 429 के साथ लौटा दिया |
| `oneuptime.telemetry.writer.forward.bytes` | काउंटर | `By` | `db.collection.name`, `encoding` | दूसरे पॉड ने टेलीमेट्री राइटर को जो बाइट भेजे, `encoding` के हिसाब से: `raw` या `gzip` |
| `oneuptime.telemetry.writer.forward.splits.count` | काउंटर | `1` | `db.collection.name` | टेलीमेट्री राइटर के लिए बहुत बड़े बैच, जिन्हें दो हिस्सों में बाँटा गया |
| `oneuptime.telemetry.writer.inflight` | गेज | `1` | — | वे बैच जिन्हें टेलीमेट्री राइटर अभी लिख रहा है |
| `oneuptime.telemetry.writer.inflight_bytes` | गेज | `By` | — | वे बाइट जिन्हें वह अभी लिख रहा है |
| `oneuptime.telemetry.body_store.operation.count` | काउंटर | `1` | `operation`, `outcome` | क्यू में प्रतीक्षा के दौरान संग्रहीत किए गए, पढ़े गए और हटाए गए पेलोड, `operation` और `outcome` के हिसाब से |
| `oneuptime.telemetry.body_store.operation.duration` | हिस्टोग्राम | `ms` | `operation` | हर एक में कितना समय लगा |
| `oneuptime.telemetry.body_store.bytes` | काउंटर | `By` | `operation` | संग्रहीत किए गए और पढ़े गए बाइट, `operation` के हिसाब से |
| `oneuptime.telemetry.decode_budget.wait.duration` | हिस्टोग्राम | `ms` | — | किसी जॉब ने अपना पेलोड डिकोड करने के लिए मेमोरी की कितनी देर प्रतीक्षा की |
| `oneuptime.telemetry.decode_budget.inflight_bytes` | गेज | `By` | — | डिकोड हो रहे पेलोड अभी जितनी मेमोरी रखे हुए हैं |
| `oneuptime.telemetry.decode_budget.waiting` | गेज | `1` | — | उस मेमोरी के लिए अभी प्रतीक्षा कर रहे जॉब |
| `oneuptime.security.address_vault.write.count` | काउंटर | `1` | `oneuptime.telemetry.signal`, `oneuptime.security.address_vault.outcome` | वे पते जिन्हें किसी स्क्रब नियम ने छिपाया और जिन्हें सुरक्षा इवेंट के लिए रखा गया, नतीजे के हिसाब से |
| `oneuptime.security.user_vault.write.count` | काउंटर | `1` | `oneuptime.telemetry.signal`, `oneuptime.security.user_vault.outcome` | वे उपयोगकर्ता जिन्हें किसी स्क्रब नियम ने छिपाया और जिन्हें सुरक्षा इवेंट के लिए रखा गया, नतीजे के हिसाब से |

### प्रोब

ये मेट्रिक्स प्रोब दर्ज करते हैं, सिवाय `probe.scheduling.*`, `probe.dispatch.lag` और `probe.monitor_test.wait` के, जिन्हें वे `app` सर्वर दर्ज करते हैं जो प्रोब को उनका काम सौंपते हैं।

| मेट्रिक | प्रकार | इकाई | एट्रिब्यूट | यह क्या मापता है |
| --- | --- | --- | --- | --- |
| `probe.monitor.check.count` | काउंटर | `1` | `monitor.type`, `outcome` | चलाई गई मॉनिटर जाँच, `monitor.type` और `outcome` के हिसाब से |
| `probe.monitor.check.duration` | हिस्टोग्राम | `ms` | `monitor.type`, `outcome` | हर जाँच में कितना समय लगा |
| `probe.monitor.check.overlap.count` | काउंटर | `1` | `monitor.type`, `outcome` | वे मॉनिटर जो उनकी एक जाँच के चलते रहने के दौरान फिर से सौंपे गए, `outcome` के हिसाब से: `deferred` या `superseded` |
| `probe.network_device.poll.count` | काउंटर | `1` | `poll_mode`, `outcome` | नेटवर्क डिवाइस पोल, `poll_mode` (`ping` या `snmp`) और `outcome` के हिसाब से |
| `probe.network_device.poll.duration` | हिस्टोग्राम | `ms` | `poll_mode`, `outcome` | हर पोल में कितना समय लगा |
| `probe.network_device.poll.slots.in_use` | गेज | `1` | — | अभी चल रहे नेटवर्क डिवाइस पोल |
| `probe.network_device.poll.slots.capacity` | गेज | `1` | — | एक साथ अधिकतम कितने चल सकते हैं (`PROBE_NETWORK_DEVICE_POLL_CONCURRENCY`) |
| `probe.network_device.poll.slots.waiting` | गेज | `1` | — | किसी स्लॉट के लिए अभी प्रतीक्षा कर रहे पोल |
| `probe.certificate_revocation.cache.lookup.count` | काउंटर | `1` | `cache`, `result` | सर्टिफ़िकेट रिवोकेशन कैश के लुकअप, `cache` (`ocsp` या `crl`) और `result` के हिसाब से |
| `probe.certificate_revocation.crl_cache.size` | गेज | `1` | — | अभी रखी गई सर्टिफ़िकेट रिवोकेशन सूचियाँ |
| `probe.certificate_revocation.crl_cache.bytes` | गेज | `By` | — | वे जितनी मेमोरी लेती हैं, `PROBE_CRL_CACHE_MAX_MB` तक सीमित |
| `probe.ingest.batch.count` | काउंटर | `1` | `outcome` | OneUptime को भेजे गए जाँच नतीजों के बैच, `outcome` के हिसाब से |
| `probe.ingest.batch.duration` | हिस्टोग्राम | `ms` | `outcome` | हर बैच को भेजने में कितना समय लगा |
| `probe.ingest.batch.size` | हिस्टोग्राम | `1` | `outcome` | हर बैच में जाँच नतीजे |
| `probe.ingest.batch.bytes` | काउंटर | `By` | `outcome` | भेजे गए बाइट |
| `probe.ingest.dropped.count` | काउंटर | `1` | `reason` | अस्वीकार किए गए या कभी न पहुँचाए गए जाँच नतीजे, `reason` के हिसाब से |
| `probe.ingest.queue.size` | गेज | `1` | — | भेजे जाने की अभी प्रतीक्षा कर रहे जाँच नतीजे |
| `probe.ingest.queue.bytes` | गेज | `By` | — | अभी प्रतीक्षा कर रहे बाइट |
| `probe.network_device.ingest.batch.count` | काउंटर | `1` | `outcome` | OneUptime को भेजे गए पोल नतीजों के बैच, `outcome` के हिसाब से |
| `probe.network_device.ingest.batch.duration` | हिस्टोग्राम | `ms` | `outcome` | हर बैच को भेजने में कितना समय लगा |
| `probe.network_device.ingest.batch.size` | हिस्टोग्राम | `1` | `outcome` | हर बैच में पोल नतीजे |
| `probe.network_device.ingest.batch.bytes` | काउंटर | `By` | `outcome` | भेजे गए बाइट |
| `probe.network_device.ingest.dropped.count` | काउंटर | `1` | `reason` | अस्वीकार किए गए या कभी न पहुँचाए गए पोल नतीजे, `reason` के हिसाब से |
| `probe.network_device.ingest.queue.size` | गेज | `1` | — | भेजे जाने की अभी प्रतीक्षा कर रहे पोल नतीजे |
| `probe.network_device.ingest.queue.bytes` | गेज | `By` | — | अभी प्रतीक्षा कर रहे बाइट |
| `probe.synthetic.slots.running` | गेज | `1` | — | अभी चल रही सिंथेटिक मॉनिटर जाँच |
| `probe.synthetic.slots.waiting` | गेज | `1` | — | किसी स्लॉट के लिए अभी प्रतीक्षा कर रही सिंथेटिक मॉनिटर जाँच |
| `probe.synthetic.rejected.count` | काउंटर | `1` | `reason` | क्यू भरी होने के कारण लौटा दी गई सिंथेटिक मॉनिटर जाँच |
| `probe.traceroute.skipped.count` | काउंटर | `1` | — | विफल जाँच के बाद के वे ट्रेसरूट जो छोड़ दिए गए, क्योंकि पहले से बहुत सारे चल रहे थे |
| `probe.scheduling.waiting` | गेज | `1` | `lane` | इस `app` सर्वर पर किसी स्लॉट के लिए अभी प्रतीक्षा कर रहे, काम के लिए प्रोब के अनुरोध, `lane` के हिसाब से: `work` या `monitor-tests` |
| `probe.scheduling.running` | गेज | `1` | `lane` | इस `app` सर्वर पर अभी चल रहे, काम के लिए प्रोब के अनुरोध |
| `probe.scheduling.slot_wait` | हिस्टोग्राम | `ms` | `lane` | प्रोब के हर अनुरोध ने किसी स्लॉट के लिए कितनी देर प्रतीक्षा की |
| `probe.scheduling.refused.count` | काउंटर | `1` | `lane`, `reason` | प्रोब के वे अनुरोध जिन्हें व्यस्त होने का जवाब मिला, `reason` के हिसाब से: `queue-full` या `waited-too-long` |
| `probe.scheduling.reconnect.count` | काउंटर | `1` | `lane` | वे जवाब जिन्होंने किसी प्रोब से दोबारा कनेक्ट करने को कहा, क्योंकि इस `app` सर्वर पर अनुरोध किसी स्लॉट का इंतज़ार कर रहे थे, ताकि उसके अगले अनुरोध किसी ऐसे सर्वर तक पहुँचें जिसमें जगह हो, `lane` के हिसाब से |
| `probe.dispatch.lag` | हिस्टोग्राम | `ms` | — | हर मॉनिटर अपने नियत समय के बाद कितनी देर से अपने प्रोब को सौंपा गया: एक पूरा अंतराल या उससे ज़्यादा का मतलब है एक छूटी हुई जाँच |
| `probe.monitor_test.wait` | हिस्टोग्राम | `ms` | — | "मॉनिटर का परीक्षण करें" के हर रन ने किसी प्रोब के लिए कितनी देर प्रतीक्षा की |

### सूचनाएँ और ऑन-कॉल

हर `notification.*` मेट्रिक क्या गिनता है, और उसके एट्रिब्यूट के मान क्या हैं, यह [सूचना डिलीवरी मेट्रिक्स](/docs/self-hosted/notification-delivery-metrics) पर है।

This release records the incidents, alerts and episodes that call for notifications, the notifications handed to providers and how the providers said they ended, the on-call policies that could not start and the maintenance events that could not move on time, the on-call shift reminders and calendar feeds, and not yet how long after their trigger or the time they were due they went out: `notification.time_to_send` and `notification.send.lag`. `oneuptime.create_chain.unfinished_at_shutdown.count` stays empty: before a Rust server answers a create, it has run the record's rules, written its on-call policies' runs and queued the job that opens its channels, which runs even if that server stops, so nothing a create sets off is lost when a server stops. A post into a Slack, Microsoft Teams, Mattermost or Matrix channel is counted but not timed, and an on-call page sent to a custom channel does not say which channel it went to.

| मेट्रिक | प्रकार | इकाई | एट्रिब्यूट | यह क्या मापता है |
| --- | --- | --- | --- | --- |
| `notification.trigger.count` | काउंटर | `1` | `notification.trigger.type`, `notification.trigger.source`, `monitor.type` | बनाई गई वे घटनाएं, अलर्ट और एपिसोड जो लोगों को सूचित करते हैं |
| `notification.send.count` | काउंटर | `1` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome`, `notification.destination`, `notification.custom_channel.id`, `notification.custom_channel.name` | किसी प्रदाता को सौंपी गई सूचनाएँ, `outcome` के हिसाब से: `success`, `failure` या `not_sent` |
| `notification.send.duration` | हिस्टोग्राम | `ms` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome`, `notification.destination`, `notification.custom_channel.id`, `notification.custom_channel.name` | प्रदाता को हर एक को लेने में कितना समय लगा |
| `notification.time_to_send` | हिस्टोग्राम | `ms` | `notification.channel`, `notification.page.start`, `notification.trigger.type`, `notification.custom_channel.id`, `notification.custom_channel.name` | अपने ट्रिगर के कितनी देर बाद कोई ऑन-कॉल पेज अपने प्रदाता तक पहुँचा |
| `notification.send.lag` | हिस्टोग्राम | `ms` | `notification.channel`, `notification.schedule`, `notification.trigger.type`, `notification.custom_channel.id`, `notification.custom_channel.name` | बाद में भेजी गई सूचना अपने नियत समय के कितनी देर बाद अपने प्रदाता तक पहुँची |
| `notification.delivery.count` | काउंटर | `1` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome` | प्रदाताओं की स्वीकार की गई सूचनाएँ कैसे ख़त्म हुईं, जैसा वे बताते हैं |
| `notification.delivery.duration` | हिस्टोग्राम | `ms` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome` | प्रदाता के स्वीकार करने के कितनी देर बाद हर एक ख़त्म हुई |
| `oneuptime.on_call.policy_start.failure.count` | काउंटर | `1` | `on_call.page.role`, `notification.trigger.type` | वे ऑन-कॉल नीतियां जिनसे किसी नई घटना, अलर्ट या एपिसोड के लिए पेज होना था, पर जो शुरू नहीं हो सकीं, इसलिए किसी को पेज नहीं किया गया |
| `oneuptime.create_chain.unfinished_at_shutdown.count` | काउंटर | `1` | `notification.trigger.type` | वे घटनाएं, अलर्ट और एपिसोड जिनके नियम, पेज और चैनल तब भी चल रहे थे जब कोई सर्वर रुका |
| `oneuptime.scheduled_maintenance.state_change.failure.count` | काउंटर | `1` | `scheduled_maintenance.state_change` | वे रखरखाव इवेंट जो समय पर शुरू या ख़त्म नहीं हो सके; हर एक को फिर से आज़माया जाता है |
| `oncall_shift_reminders` | काउंटर | `1` | `oneuptime.oncall_shift_reminder.outcome` | ऑन-कॉल शिफ़्ट रिमाइंडर और बदलाव की सूचनाएँ, नतीजे के हिसाब से |
| `oncall_calendar_render_duration_ms` | हिस्टोग्राम | `ms` | `oneuptime.oncall_calendar.feed_kind` | किसी ऑन-कॉल कैलेंडर फ़ीड को बनने में कितना समय लगा |
| `oncall_calendar_render_events` | हिस्टोग्राम | `1` | `oneuptime.oncall_calendar.feed_kind` | बनाए गए हर कैलेंडर फ़ीड में इवेंट |

### लाइव अपडेट

लोगों ने जो पेज खोल रखे हैं, वे लाइव अपडेट के ज़रिए उन रिकॉर्ड पर नज़र रखते हैं जिन्हें वे दिखाते हैं।

This release records the pages connected and what they follow, the requests to follow records, the connections by transport, the changes queued, told and dropped, and how long a write waited to learn who could read its records before it. `oneuptime.realtime.cluster.rpc.duration` and `oneuptime.realtime.cluster.rpc.timeout.count` stay empty: a Rust server does not look for the pages listening on the other servers. It sends each change to them all, and each tells its own pages; before a write that may take a record away from someone, it asks them all who among their own pages could read it.

| मेट्रिक | प्रकार | इकाई | एट्रिब्यूट | यह क्या मापता है |
| --- | --- | --- | --- | --- |
| `oneuptime.realtime.connections.active` | गेज | `1` | — | अभी कनेक्टेड ब्राउज़र |
| `oneuptime.realtime.rooms.active` | गेज | `1` | — | रिकॉर्ड के वे प्रकार जिन पर वे अभी नज़र रखते हैं |
| `oneuptime.realtime.pending_events` | गेज | `1` | — | भेजे जाने की अभी प्रतीक्षा कर रहे बदलाव |
| `oneuptime.realtime.join.count` | काउंटर | `1` | `oneuptime.realtime.outcome` | रिकॉर्ड पर नज़र रखने के अनुरोध, नतीजे के हिसाब से |
| `oneuptime.realtime.connection.count` | काउंटर | `1` | `oneuptime.realtime.transport` | लाइव अपडेट के कनेक्शन, उस ट्रांसपोर्ट के हिसाब से जिस पर वे खुले (`websocket`, `polling`), और वे लॉन्ग-पोलिंग कनेक्शन जो WebSocket पर चले गए (`upgraded`) |
| `oneuptime.realtime.event.count` | काउंटर | `1` | `oneuptime.realtime.table`, `oneuptime.realtime.event_type`, `oneuptime.realtime.outcome` | क्यू में डाले गए, भेजे गए या छोड़े गए बदलाव, टेबल, बदलाव के प्रकार और नतीजे के हिसाब से |
| `oneuptime.realtime.cluster.rpc.duration` | हिस्टोग्राम | `ms` | `oneuptime.realtime.outcome` | सर्वर को एक-दूसरे से यह जानने में कितना समय लगा कि किसी बदलाव पर कौन नज़र रखता है |
| `oneuptime.realtime.cluster.rpc.timeout.count` | काउंटर | `1` | — | उनमें से वे जिनका समय समाप्त हो गया |
| `oneuptime.realtime.before_write.decision.duration` | हिस्टोग्राम | `ms` | `oneuptime.realtime.table`, `oneuptime.realtime.event_type`, `oneuptime.realtime.outcome` | किसी बदलाव ने यह जानने के लिए कितनी देर प्रतीक्षा की कि उसके छुए रिकॉर्ड कौन पढ़ सकता है |
| `oneuptime.realtime.before_write.decision.skipped.count` | काउंटर | `1` | `oneuptime.realtime.table`, `oneuptime.realtime.event_type` | वे बदलाव जिनके लिए किसी के पढ़ने की अनुमति जाँचने की ज़रूरत नहीं पड़ी |

### वर्कफ़्लो, रनबुक, Runner और AI

This release records the workflow runs and components, the runbook runs and steps, the calls to AI models and the tools OneUptime AI and its MCP server ran, and not yet the jobs a runner ran, which a runner records itself: `oneuptime.runner.job.count`, `oneuptime.runner.job.duration` and `oneuptime.runner.job.active`.

| मेट्रिक | प्रकार | इकाई | एट्रिब्यूट | यह क्या मापता है |
| --- | --- | --- | --- | --- |
| `oneuptime.workflow.run.count` | काउंटर | `1` | `outcome`, `mode` | वर्कफ़्लो रन, `outcome` और `mode` के हिसाब से |
| `oneuptime.workflow.run.duration` | हिस्टोग्राम | `ms` | `outcome`, `mode` | हर रन में कितना समय लगा |
| `oneuptime.workflow.component.count` | काउंटर | `1` | `workflow.component.id`, `outcome` | चलाए गए वर्कफ़्लो कंपोनेंट, `workflow.component.id` और `outcome` के हिसाब से |
| `oneuptime.workflow.component.duration` | हिस्टोग्राम | `ms` | `workflow.component.id`, `outcome` | हर एक में कितना समय लगा |
| `oneuptime.runbook.execution.count` | काउंटर | `1` | `outcome` | रनबुक रन, `outcome` के हिसाब से |
| `oneuptime.runbook.execution.duration` | हिस्टोग्राम | `ms` | `outcome` | हर एक में कितना समय लगा |
| `oneuptime.runbook.step.count` | काउंटर | `1` | `runbook.step.type`, `outcome` | चलाए गए रनबुक चरण, `runbook.step.type` और `outcome` के हिसाब से |
| `oneuptime.runbook.step.duration` | हिस्टोग्राम | `ms` | `runbook.step.type`, `outcome` | हर चरण में कितना समय लगा |
| `oneuptime.runner.job.count` | काउंटर | `1` | `job.kind`, `job.subtype`, `outcome` | किसी Runner ने जो जॉब चलाए, `job.kind` (`runbook` या `code_fix`) और `outcome` के हिसाब से |
| `oneuptime.runner.job.duration` | हिस्टोग्राम | `ms` | `job.kind`, `job.subtype`, `outcome` | हर जॉब में कितना समय लगा |
| `oneuptime.runner.job.active` | अप-डाउन काउंटर | `1` | `job.kind` | किसी Runner पर अभी चल रहे जॉब |
| `gen_ai.client.operation.count` | काउंटर | `1` | `gen_ai.provider.name`, `gen_ai.request.model`, `gen_ai.operation.name`, `outcome` | किसी AI मॉडल को किए गए कॉल, प्रदाता, मॉडल और `outcome` के हिसाब से |
| `gen_ai.client.operation.duration` | हिस्टोग्राम | `ms` | `gen_ai.provider.name`, `gen_ai.request.model`, `gen_ai.operation.name`, `outcome` | हर कॉल में कितना समय लगा |
| `gen_ai.client.token.usage` | काउंटर | `1` | `gen_ai.provider.name`, `gen_ai.request.model`, `gen_ai.token.type` | इस्तेमाल किए गए टोकन, प्रदाता, मॉडल और `gen_ai.token.type` के हिसाब से |
| `oneuptime.ai.tool.call.count` | काउंटर | `1` | `ai.tool.name`, `outcome` | OneUptime AI ने जो टूल चलाए, `ai.tool.name` और `outcome` के हिसाब से |
| `oneuptime.ai.tool.call.duration` | हिस्टोग्राम | `ms` | `ai.tool.name`, `outcome` | हर एक में कितना समय लगा |
| `oneuptime.mcp.tool.call.count` | काउंटर | `1` | `mcp.tool.name`, `outcome` | OneUptime के MCP सर्वर ने जिन टूल कॉल का जवाब दिया, `mcp.tool.name` और `outcome` के हिसाब से |
| `oneuptime.mcp.tool.call.duration` | हिस्टोग्राम | `ms` | `mcp.tool.name`, `outcome` | हर एक में कितना समय लगा |

### साइन-इन, सीमाएँ, बिलिंग और इंटीग्रेशन

This release records the sign-in attempts, the requests the rate limits refused and the integrations a minute's run left due for a read, and not yet `oneuptime.license.sync.count`, `oneuptime.billing.webhook.count`, `oneuptime.billing.metered_report.count`, `oneuptime.billing.metered_report.pass.count`, `oneuptime.billing.metered_report.pass.duration`, `oneuptime.billing.metered_report.pass.projects_left` and `oneuptime.marketplace.usage_report.count`.

| मेट्रिक | प्रकार | इकाई | एट्रिब्यूट | यह क्या मापता है |
| --- | --- | --- | --- | --- |
| `oneuptime.auth.attempt.count` | काउंटर | `1` | `auth.method`, `outcome` | साइन-इन के प्रयास, `auth.method` और `outcome` के हिसाब से |
| `oneuptime.rate_limit.rejected.count` | काउंटर | `1` | `rate_limit.scope`, `rate_limit.granularity` | रेट लिमिट से अस्वीकार हुए अनुरोध, `rate_limit.scope` के हिसाब से |
| `oneuptime.rate_limit.unavailable.count` | काउंटर | `1` | — | रेट लिमिट जाँच जो Valkey के जवाब न देने के कारण नहीं चल सकीं |
| `oneuptime.connection_read.due_unclaimed` | हिस्टोग्राम | `1` | `connection.kind`, `reason` | वे इंटीग्रेशन जिनका शेड्यूल किया गया रीड नियत था, पर जिन्हें एक मिनट के रन ने अगले रन के लिए छोड़ दिया, `connection.kind` और `reason` के हिसाब से |
| `oneuptime.license.sync.count` | काउंटर | `1` | `outcome` | Enterprise लाइसेंस जाँच, `outcome` के हिसाब से |
| `oneuptime.billing.webhook.count` | काउंटर | `1` | `billing.event.type`, `outcome` | बिलिंग प्रदाता के संभाले गए इवेंट, `billing.event.type` और `outcome` के हिसाब से |
| `oneuptime.billing.metered_report.count` | काउंटर | `1` | `billing.product`, `outcome` | बिलिंग को भेजी गई उपयोग रिपोर्ट, `billing.product` और `outcome` के हिसाब से |
| `oneuptime.billing.metered_report.pass.count` | काउंटर | `1` | `event` | हर प्रोजेक्ट पर दैनिक उपयोग रिपोर्ट के दौर, `event` के हिसाब से: `started` या `finished` |
| `oneuptime.billing.metered_report.pass.duration` | हिस्टोग्राम | `s` | — | एक दौर में कितना समय लगा |
| `oneuptime.billing.metered_report.pass.projects_left` | गेज | `1` | — | वे प्रोजेक्ट जिनकी रिपोर्ट चल रहे दौर को अभी भेजनी है |
| `oneuptime.marketplace.usage_report.count` | काउंटर | `1` | `marketplace.provider`, `outcome` | किसी क्लाउड मार्केटप्लेस को भेजी गई उपयोग रिपोर्ट, `marketplace.provider` और `outcome` के हिसाब से |

## समस्या निवारण

:::details कुछ नहीं आता
जाँचें कि एंडपॉइंट और हेडर, या `none`, दोनों सेट हैं, और Docker Compose पर यह कि हर सेवा का `DISABLE_TELEMETRY_FOR_*` स्विच `false` है। फिर OneUptime को रीस्टार्ट करें। शुरू होते समय, जब वह कोई हेडर नहीं पढ़ पाता, या जब वह कुछ नहीं भेजता, तो वह एक चेतावनी लॉग करता है, और कारण बताता है।
:::

:::details "इस OneUptime की निगरानी करें" चालू है, और कुछ नहीं आता
Admin Dashboard में इसका पेज, जब बता सकता है, तो कारण बताता है: एनवायरनमेंट अपना एक एंडपॉइंट बताता है, जिसे सेवाएँ इसके बजाय भेजती हैं; `DISABLE_TELEMETRY_INGESTION` `true` है, इसलिए यह सर्वर कोई टेलीमेट्री नहीं लेता; या प्रोजेक्ट की इंजेशन कुंजी हटा दी गई, बंद कर दी गई या समाप्त हो गई है, और स्विच को बंद करके फिर से चालू करने से नई कुंजी बन जाती है। ग्लोबल प्रोब OneUptime के साथ अपने अगले चेक-इन पर, एक मिनट के भीतर, भेजना शुरू करता है।
:::

:::details मेट्रिक्स पोर्ट जवाब नहीं देता
शुरू होते समय OneUptime एक पंक्ति लॉग करता है जो कारण बताती है: सेटिंग कोई पोर्ट नहीं है, पोर्ट किसी दूसरी प्रोसेस के पास है, या सेवा की अपनी टेलीमेट्री बंद है। Docker Compose पर पोर्ट प्रकाशित नहीं होता: इसे OneUptime के Docker नेटवर्क से स्क्रेप करें, और किसी प्रोब का पोर्ट उसके सर्वर के `127.0.0.1` पर।
:::

:::details कोई ServiceMonitor या PrometheusRule नहीं बना
क्लस्टर में Prometheus Operator के CRD नहीं हैं, और `helm install` के प्रिंट किए नोट्स यही बताते हैं। Prometheus Operator इंस्टॉल करें, जिसे kube-prometheus-stack इंस्टॉल करता है, फिर `helm upgrade` दोबारा चलाएँ।
:::

:::details Prometheus, ServiceMonitor को स्क्रेप नहीं करता
आपका Prometheus, ServiceMonitor और नियम उनके लेबल से चुनता है। उसका लेबल `metrics.serviceMonitor.labels` और `metrics.prometheusRule.labels` में रखें, जैसे `release: kube-prometheus-stack`।
:::

:::details OneUptime प्रोजेक्ट में कोई गिनती बस बढ़ती ही जाती है
मेट्रिक्स चलते हुए कुल योग के रूप में आते हैं। मेट्रिक्स टेम्पोरैलिटी को `delta` पर सेट करें, जैसा [कोई OneUptime प्रोजेक्ट](#कोई-oneuptime-प्रोजेक्ट) में है।
:::

## अगले कदम

:::cards
- [सूचना डिलीवरी मेट्रिक्स](/docs/self-hosted/notification-delivery-metrics): सूचना मेट्रिक्स क्या गिनते हैं, और उन पर सेट करने के लिए SLO।
- [PromQL](/docs/telemetry/promql): किसी प्रोजेक्ट में इनमें से किसी भी मेट्रिक का चार्ट बनाएँ और उसकी क्वेरी करें।
- [मेट्रिक्स मॉनिटर](/docs/monitor/metrics-monitor): इनमें से किसी पर भी अलर्ट करें।
- [वास्तुकला](/docs/self-hosted/architecture): वे सेवाएँ जिनसे ये आते हैं।
:::
