# Metrikövervakning

En metrikmonitor frågar efter de mätvärden som dina applikationer och din infrastruktur skickar till OneUptime, kombinerar dem med formler när du behöver ett förhållande eller en summa, och jämför resultatet med dina kriterier över ett rullande tidsintervall. Använd den för förfrågningstakt, felandelar, ködjup, CPU, minne och disk (vilken numerisk serie som helst), med ett larm per värd eller per container när du grupperar den.

:::cards
- [Skapa monitorn](#skapa-en-metrikmonitor): Frågor, formler, ett tidsintervall och kriterier.
- [Så utvärderas den](#så-utvärderas-den): Datapunkter, formler och kriteriernas aggregering.
- [Genomgånget exempel](#genomgånget-exempel-en-kö-som-växer): Samma data under varje aggregering.
- [Larm per serie](#larm-per-serie-group-by): Ett larm per värd, container eller monteringspunkt.
:::

## Så fungerar det

```mermaid title="Från metrikfrågor till en status, varje minut"
flowchart TB
    Src["Applikationer och värdar"] -->|OpenTelemetry| Store[("Mätvärden i OneUptime")]
    Store --> Query["Frågor a, b<br/>en datapunkt per intervall"]
    Query --> Formula["Formler, som a / b * 100"]
    Formula --> Reduce["Kriteriets aggregering<br/>Genomsnitt, Maximum, Any Value"]
    Reduce --> Check{"Villkor uppfyllt?"}
    Check -->|Ja| Act["Ändra status,<br/>larm eller incident"]
```

Varje minut kör OneUptime var och en av monitorns metrikfrågor över dess tidsintervall. En fråga returnerar en datapunkt per tidsintervall, och formler kombinerar frågorna intervall för intervall. Varje kriterium reducerar sedan datapunkterna från den fråga eller formel som det kontrollerar (till deras genomsnitt, deras maximum eller ett test av varje punkt) och jämför resultatet med sitt tröskelvärde.

## Innan du börjar

- Dina applikationer eller din infrastruktur skickar mätvärden till OneUptime via OpenTelemetry. Se [OpenTelemetry](/docs/telemetry/open-telemetry).
- Känn till mätvärdets namn och de attribut som du vill filtrera eller gruppera på. Listorna **Mätvärde** och **Gruppera efter** erbjuder bara namn och attribut som OneUptime har tagit emot.

## Skapa en metrikmonitor

:::steps
### Börja en ny monitor

Gå till **Monitorer** och klicka på **Skapa monitor**. Eller bygg i mätvärdesutforskaren det diagram du vill bevaka och klicka på **Skapa monitor från den här vyn**: den nya monitorn börjar med dess frågor.

### Välj Metrics

Under **Monitortyp** klickar du på **Fler monitortyper** och väljer **Mätvärden** under **Telemetri**, eller skriver `metrics` i sökrutan. Ange ett **Namn** och klicka sedan på **Nästa**.

### Lägg till metrikfrågorna

I **Mätvärde att bevaka** väljer du ett **Mätvärde** och hur det ska aggregeras med **Aggregera efter**. Öppna **Filter och gruppering** för att filtrera efter attribut eller gruppera med **Gruppera efter**. Klicka på **Lägg till mätvärde** för ännu en fråga, eller på **Lägg till formel** för att kombinera dem. Diagrammet under frågorna visar de senaste timmarna, med regelns värde som en röd linje, så att du ser de värden som regeln kommer att kontrollera.

### Säg när det ska larmas

I **När det ska larmas** väljer du under **Mätt som** hur mätvärdet mäts, och sedan ett **Tidsfönster**, ett **Villkor** och ett **Värde**. När steget har mer än en fråga eller formel väljer du också vilket **Mätvärde** regeln läser. Meningen under dem upprepar regeln med vanliga ord.

### Välj vad som händer

I **Vad som händer** väljer du **Skapa ett larm**, **Deklarera en incident** eller **Båda**, och ger det en titel och en allvarlighetsgrad. Medan regeln matchar visar monitorn statusen under **Fler fält**; när den slutar matcha går monitorn tillbaka till sin standardstatus, och larmet eller incidenten löser sig själv.

### Skapa monitorn

Klicka på **Skapa monitor**. Monitorn öppnas på sin sida **Översikt**, och dess första utvärdering körs inom en minut. Kortet högst upp på sidan visar det monitorn kontrollerar, så som den läser det, under de senaste tre timmarna: varje kriteriums värde är en linje över frågan eller formeln som det jämför, sidan som larmar är skuggad, och monitorns statusändringar och de incidenter och larm den öppnar är markerade på tidslinjen, så att du ser hur nära mätvärdet är att larma. Välj ett annat tidsintervall, dra över ett diagram för att zooma in, eller ändra och lägg till mätvärden direkt där; ett värde på en summa eller ett antal ritas på intervall vars punkter är en minut långa, så som monitorn räknar dem.
:::

## Vad den frågar efter

### Metrikfrågor

| Fält | Vad det gör | Standard |
| --- | --- | --- |
| **Mätvärde** | Det mätvärde som frågas efter. | Obligatoriskt |
| **Aggregera efter** | Hur värdena i varje tidsintervall kombineras till en datapunkt: Genomsn., Summa, Min, Max, Antal eller en percentil (P50, P75, P90, P95 eller P99). | Genomsn. |
| **Filtrera på attribut** (under **Filter och gruppering**) | Bara serier vars attribut uppfyller dessa villkor. | Inget filter |
| **Gruppera efter** (under **Filter och gruppering**) | En serie per unikt värde av dessa attribut (se [Larm per serie](#larm-per-serie-group-by)). | En serie |

Varje fråga och formel får en variabel (`a`, `b`, `c` och så vidare) i den ordning du lägger till dem. Ett kriterium anger frågan eller formeln som det jämför med den här variabeln, och sparas inte om monitorn saknar en med det namnet. En monitor som sparades innan OneUptime kontrollerade detta kan fortfarande ha ett sådant kriterium: det bedöms i stället efter den första frågan, och monitorns sida och loggen över dess kontroller säger det tills du väljer en annan.

### Formler

En formel kombinerar frågevariabler med `+`, `-`, `*`, `/`, `%`, `^` och parenteser, intervall för intervall. Du kan skriva variablerna med eller utan ett inledande `$`:

- `a / b * 100`: den andel av `b` som `a` utgör, i procent
- `a + b`: två mätvärden adderade
- `a - b`: skillnaden mellan dem

### Rullande tidsfönster

**Tidsfönster** i **När det ska larmas** anger hur långt bakåt varje utvärdering ser: **Senaste 1 minuten**, **Senaste 5 minuterna**, **Senaste 10 minuterna**, **Senaste 15 minuterna**, **Senaste 30 minuterna**, **Senaste 1 timmen**, **Senaste 2 timmarna**, **Senaste 3 timmarna**, **Senaste 6 timmarna**, **Senaste 12 timmarna**, **Senaste 24 timmarna**, **Senaste 2 dagarna**, **Senaste 3 dagarna**, **Senaste 7 dagarna**, **Senaste 14 dagarna**, **Senaste 30 dagarna**, **Senaste 60 dagarna**, **Senaste 90 dagarna**, **Senaste 180 dagarna** eller **Senaste 365 dagarna**.

Ju längre fönstret är, desto bredare är varje tidsintervall, så en datapunkt står för mer tid:

| Tidsfönster | En datapunkt per |
| --- | --- |
| Senaste 1 minuten till Senaste 3 timmarna | minut |
| Senaste 6 timmarna, Senaste 12 timmarna | 5 minuter |
| Senaste 24 timmarna | 15 minuter |
| Senaste 2 dagarna, Senaste 3 dagarna | 30 minuter |
| Senaste 7 dagarna | timme |
| Senaste 14 dagarna, Senaste 30 dagarna | dag |
| Senaste 60 dagarna till Senaste 180 dagarna | vecka |
| Senaste 365 dagarna | månad |

## Så utvärderas den

- **Varje minut.** En metrikmonitor kontrolleras inte av sonder, så den har inget intervall att ange och ingen sida **Sonder och intervall**.
- **Först frågor, sedan formler.** Varje fråga returnerar en datapunkt per tidsintervall i tidsintervallet, med sin **Aggregera efter**. Formler räknas ut för varje intervall från frågornas datapunkter. En fråga som räknar det som hände, summan eller antalet av en räknare eller ett histogram, räknar 0 i ett intervall där den inte har någon datapunkt, när intervallet har varit slut i en minut, så en andel misslyckanden är 0% där inget misslyckades. En mätare, ett medelvärde eller en percentil utan datapunkt är okänd, och formeln utelämnar det intervallet.
- **Sedan regelns mått.** Regeln reducerar datapunkterna för sitt mätvärde till det som den jämför med sitt värde, som **Mätt som** säger:

| Mätt som | I de egna kriterierna | Villkoret kontrolleras mot… |
| --- | --- | --- |
| Genomsnittet | Genomsnitt | genomsnittet av datapunkterna |
| Summan | Summa | summan av datapunkterna |
| Det högsta värdet | Maximum Value | den högsta datapunkten |
| Det lägsta värdet | Minimum Value | den lägsta datapunkten |
| Varje värde (hela fönstret) | All Values | varje datapunkt: alla måste uppfylla villkoret och täcka hela tidsintervallet |
| Något värde (vid någon tidpunkt) | Any Value | varje datapunkt: det räcker att en av dem uppfyller villkoret |

- **Kriterier uppifrån och ned.** På en monitor utan Group By avgör det första kriteriet som matchar, så lägg det allvarligaste överst. En grupperad monitor kontrollerar alla kriterier för varje serie (se [Utvärderingen av kriterier skiljer sig](#utvärderingen-av-kriterier-skiljer-sig)).
- **Ingen data är inte noll.** När frågan inte returnerar några datapunkter i tidsintervallet gör regeln det som **Om det inte finns några data** säger, under **Fler fält** i **När det ska larmas**: **Ingenting** (standard: regeln matchar inte), **Räkna det som noll** eller **Larma, som om den matchade**. Ett histograms medelvärde och percentiler har ingen datapunkt så länge inget mäts: en tjänst utan förfrågningar har ingen svarstid.
- **En serie som tar slut är ingen data.** När Prometheus-mottagaren i en collector inte längre kan läsa en serie, eftersom skrapningen misslyckades eller serien har försvunnit, skickar den en staleness-markör: en datapunkt utan värde. Serien slutar där. En markör är aldrig ett värde på 0: ett intervall som bara innehåller markörer har ingen datapunkt, och en markör bredvid verkliga värden ändrar inget av dem. Därför utlöser en misslyckad skrapning aldrig en regel som larmar under ett tröskelvärde, och en regel som larmar om tystnad utlöses så snart tidsintervallet inte innehåller något annat än markörer.
- **Varje värde behöver hela tidsintervallet.** En serie uppfyller en regel mätt som **Varje värde (hela fönstret)** först när dess datapunkter täcker tidsintervallet, från början till nu, utan en lucka på mer än en saknad datapunkt. Data som fortsätter att komma fram försenade – CloudWatchs, eller data från en collector vars klocka går efter – räknas så långt de räcker, och larmet eller incidenten visar hur försenade de kommer fram. En värd, container eller deployment som just har börjat skicka data, eller som har varit tyst en stund, väntar tills den har data för ett helt tidsintervall, och utvärderingsloggen visar hur långt den har kommit: `Waiting for 15 minutes of data: 2 of 15 minutes so far`. En serie vars larm eller incident redan är öppen bedöms bara på sina datapunkter, så en kort lucka i dess data löser den inte. När mätvärdet rapporteras mer sällan än tidsintervallet är långt, räknas en enstaka datapunkt för hela intervallet när den är några minuter gammal; för att bedöma hur länge ett värde varar bör tidsintervallet vara minst två rapporteringsintervall långt.
- **OneUptimes eget avbrott är inte tystnad.** Så länge tidsintervallet innehåller tid då OneUptime självt inte tog emot data (det startade om, uppgraderades eller arbetade ikapp en eftersläpning) väntar kontrollen: statusen ändras inte, och ingen incident eller larm öppnas eller löses, oavsett vad **Om det inte finns några data** säger. Se [När OneUptime inte tar emot data](/docs/monitor/when-oneuptime-is-not-receiving).
- **En kontroll har gränser.** En monitor kan ha upp till 50 frågor och 50 formler, en fråga upp till 50 filter på attribut, och ett filter kan söka efter en text på upp till 2 000 tecken. Frågorna i en kontroll har tillsammans fyra och en halv minut, och det de hittar får ta upp till 384 MB minne: i regel tillräckligt för två frågor på 100 000 datapunkter vardera med en formel av dem. En monitor som går över någon av de här gränserna bedöms inte: den öppnar och löser ingenting, och dess loggar säger vilken gräns det är. Om det varar i en timme får monitorns ägare besked en gång. Filtrera då frågorna, gruppera efter färre attribut eller dela upp dem på fler monitorer. På en server som du själv driftar ger `TELEMETRY_MONITOR_EVALUATION_MAX_MEGABYTES_PER_CHECK` i [inställningarna](/docs/self-hosted/settings-reference) en kontroll mer minne.

## Kriterier

Dessa monitorer utvärderar alltid **Mätvärde**: det aggregerade värdet av den konfigurerade metrikfrågan eller formeln. **När det ska larmas** ställer in ett kriterium utifrån **Mätt som**, **Tidsfönster**, **Villkor** och **Värde**. När mätvärdet har en enhet väljer du värdets enhet bredvid det. Dess **Villkor** är **Över**, **På eller över**, **Under**, **På eller under**, **Exakt**, **Allt utom**, **Ovanligt hög**, **Ovanligt låg**, **Ovanligt hög eller låg**, **Väntas stiga över** eller **Väntas sjunka under**. För flera kriterier, till exempel allvarlighetsband, klickar du på **Redigera som egna kriterier** under **Fler fält** i **Vad som händer**: varje kriterium där har ett **Mätvärde**, en **Aggregering**, ett **Villkor** och en **Tröskel**.

| Villkor | Matchar när värdet är… |
| --- | --- |
| **Större än** | över tröskelvärdet |
| **Större än eller lika med** | lika med tröskelvärdet eller högre |
| **Mindre än** | under tröskelvärdet |
| **Mindre än eller lika med** | lika med tröskelvärdet eller lägre |
| **Lika med** | exakt tröskelvärdet |
| **Inte lika med** | allt utom tröskelvärdet |
| **Onormalt hög** | över det förväntade intervallet för den här timmen i veckan |
| **Onormalt låg** | under det intervallet |
| **Avvikande** | utanför det intervallet, åt vilket håll som helst |
| **Väntas stiga över** | är på väg över tröskeln: trenden ligger över den vid slutet av **Tidshorisont** |
| **Väntas sjunka under** | är på väg under tröskeln, vid slutet av **Tidshorisont** |
| **Inga data** | frånvarande: frågan skickade ingenting i fönstret |
| **Har data** | närvarande: frågan skickade något i fönstret |

Avvikelsevillkoren har inget tröskelvärde. **När det ska larmas** visar i stället **Känslighet** (Låg, Medel, som är standard, eller Hög), och de egna kriterierna även ett **Baslinjefönster** (14 dagar, som är standard, 28, 60 eller 90), och varje datapunkt jämförs med samma timme i veckan på tidigare dagar, så långt tillbaka som det fönstret räcker. Det som händer nu ingår aldrig i jämförelsen, så en förändring som består fortsätter att larma tills den en vecka senare har kommit in i de tidigare dagarna. Tills den timmen i veckan har två veckors historik lär sig kriteriet fortfarande och ger inga larm.

Prognosvillkoren jämför vart mätvärdet är på väg med tröskeln, så en disk som fylls lite varje dag larmar dagar innan den är full. Varje kontroll drar en rät linje genom varje series datapunkter i **Tidsfönster** och följer den så långt fram som **Tidshorisont** anger, från 1 timme till 30 dagar: en vecka om du inte ändrar det. Kriteriet matchar när linjen har passerat tröskeln vid slutet av den tiden, och dess incident säger vart mätvärdet är på väg och när det passerar tröskeln. Välj ett långt fönster, till exempel **Senaste 7 dagarna**, så att linjen följer hur mätvärdet växer och inte dess dagliga svängningar. En serie får en prognos när dess data täcker halva fönstret, och inte längre när dess data slutar komma. För att få en varning innan ett filsystem blir fullt, bevaka `system.filesystem.utilization` med Max, grupperat per värd och monteringspunkt, och larma när det väntas stiga över 90 % inom 7 dagar.

Vad en datapunkt jämförs med beror på frågan:

- **Dess tjänster.** En monitor som namnger tjänster jämförs bara med de tjänsterna. En som inte namnger någon jämförs med alla tjänster som rapporterar metriken.
- **Ett medelvärde, minimum, maximum eller percentil av en vanlig metrik** jämförs med metrikens mätvärden, så långt tillbaka som **Baslinjefönster** räcker.
- **En summa eller ett antal, och varje fråga på ett histogram,** jämförs med frågans egna datapunkter, och det gör även en percentil av metriken `_bucket` från ett Prometheus-histogram. Datapunkterna sparas lika länge som dina metriker, så jämförelsen räcker inte längre tillbaka än så: 15 dagar, om du inte har ändrat det.
- **En fråga som är filtrerad eller grupperad på ett attribut** jämförs med sina egna datapunkter, varje serie med sina, så att en värd bedöms utifrån vad just den värden gör. De når så långt tillbaka som dina metriker sparas. Är det under två veckor jämförs ett medelvärde, ett minimum, ett maximum eller en percentil i stället med alla serier i dess tjänster, vilket bara märker en förändring som är tillräckligt stor för att lämna allas intervall, och en summa, ett antal eller en fråga på ett histogram fortsätter att lära sig. En percentil av ett histogram fortsätter alltid att lära sig, om den inte är av en `_bucket`-metrik från Prometheus. En monitor som är uppdelad i fler än 5 000 serier behandlas som om dina metriker sparades i under två veckor.

En summa eller ett antal räknas bara som lågt på en fullständig datapunkt med ytterligare en fullständig efter sig, eftersom de nyaste fortfarande fylls på. Ett fönster på en minut kan därför bara hitta ett som är högt.

En metrikmonitor som skapats i Skapa monitor börjar med en regel på sin första fråga: **Genomsnittet** över **Senaste 5 minuterna**, **Över** det **Värde** du anger, och **Skapa ett larm**.

En ny metrikmonitor som skapats via API:et eller Terraform har bara de kriterier du ger den. Utan kriterier bedöms den aldrig och stannar i den status den började i. De här två på dess första fråga är en början, båda med aggregeringen **Minst ett värde**:

| Kriterium | Villkor | Effekt |
| --- | --- | --- |
| Kontrollera om … är offline | **Lika med** `0` | Markerar monitorn som offline och deklarerar en incident, som löses automatiskt |
| Kontrollera om … är online | **Större än** `0` | Markerar monitorn som online |

> [!NOTE]
> Offline-kriteriet utlöses av ett rapporterat värde på 0, inte av tystnad. För att varnas när ett mätvärde slutar komma ställer du in dess **Om ingen data** på **Utlösare**.

## Genomgånget exempel: en kö som växer

Du vill ha en incident när checkout-kön förblir djup. Fråga `a` är mätaren `checkout.queue.depth`, med **Aggregera efter** Max, och **Tidsfönster** är **Senaste 5 minuterna**. En utvärdering ser dessa fem datapunkter på en minut vardera:

| Minut | 10:01 | 10:02 | 10:03 | 10:04 | 10:05 |
| --- | --- | --- | --- | --- | --- |
| `a` | 640 | 980 | 1 500 | 1 620 | 1 100 |

En regel **Över** `1000` ger ett olika svar för varje val under **Mätt som**:

| Mätt som | Jämfört med 1 000 | Matchar? |
| --- | --- | --- |
| Genomsnittet | 1 168 | Ja |
| Summan | 5 840 | Ja |
| Det högsta värdet | 1 620 | Ja |
| Det lägsta värdet | 640 | Nej |
| Varje värde (hela fönstret) | 640, 980, 1 500, 1 620, 1 100 | Nej: två punkter är inte över 1 000 |
| Något värde (vid någon tidpunkt) | 640, 980, 1 500, 1 620, 1 100 | Ja: 1 500 är det |

**Genomsnittet** larmar om en ihållande eftersläpning och bortser från en enstaka djup minut; **Varje värde (hela fönstret)** väntar tills varje minut i intervallet är djup; **Något värde (vid någon tidpunkt)** larmar vid den första djupa minuten.

## Larm per serie (Group By)

**Gruppera efter** på en metrikfråga delar upp frågan i en serie per unikt attributvärde (en per värd, en per container, en per monteringspunkt), och en monitor med Group By utvärderar varje serie oberoende. Den enda inställningen är skillnaden mellan "flottan mår dåligt" och "`prod-db-01` mår dåligt".

### Ett larm per grupp

Med Group By satt till `host.name` ger en monitor för diskanvändning som håller koll på femtio värdar **ett larm (eller incident) per värd över tröskelvärdet**. När värd A fylls öppnar den sitt eget larm; när värd B fylls tio minuter senare öppnar den en andra, separat larm bredvid.

Utan Group By är samma monitor en enda skalär: frågan slår ihop alla värdar till ett tal och monitorn ger **ett larm för hela monitorn**. Så länge det larmet är öppet ger en andra värd över tröskelvärdet ingenting (monitorn varnar redan, så det finns inget nytt att ge) och jourhavande tekniker får aldrig höra om värd B. **Att ange Group By är sättet att få larm per värd.** Vill du bli larmad per värd, per container eller per monteringspunkt anger du det.

### Oberoende lösning

Varje larm per grupp följer sin egen grupp. När värd A sjunker under tröskelvärdet igen löses dess larm av sig själv, och larmet för värd B förblir öppen tills värd B återhämtar sig. Att en grupp återhämtar sig stänger aldrig en annan grupps larm.

En grupp som inte skickar något har inte återhämtat sig. När dess etiketter namnger en värd, ett kluster, en databas eller en annan resurs som OneUptime listar, och inget hörs från den resursen medan andra rapporterar, förblir dess larm öppet och monitorn behåller den status den fått av gruppen. Utvärderingen i monitorns loggar namnger resursen och sedan när den varit tyst. Larmet löses när resursen rapporterar igen och mår bra, när den arkiveras eller när den varit tyst i 24 timmar. En grupp som upphör medan dess resurs fortfarande rapporterar, som en borttagen pod eller en avmonterad disk, löses av sig själv. Med **Om ingen data** satt till **Treat As Zero** räknas en tyst grupp som 0, så dess larm löses, om inte även 0 uppfyller kriteriet.

En monitor som är grupperad efter värd, kluster eller en annan listad resurs märker också när en av dem slutar skicka, om dess kriterium säger vad data som saknas betyder. Den väntar sig data från högst 10 000 resurser, de första i namnordning. Finns det fler kan en av de andra tystna utan ett larm, och utvärderingen säger det.

### Många grupper på en gång

En kontroll öppnar ett kriteriums larm för högst 50 grupper och dess incident för högst 50. När fler grupper hamnar över tröskelvärdet samtidigt, som när en nod går ner med alla sina poddar, får de första 50 sitt eget, och ett larm (eller en incident) till öppnas för resten: titeln säger hur många grupper det står för, och beskrivningen namnger dem. Medan det är öppet öppnar de grupperna inget eget, och det löses så snart ingen av dem är över tröskelvärdet längre. En grupp som hamnar över tröskelvärdet senare får sitt eget, som varje grupp.

### Varje serie i översikten

Monitorns **Översikt** listar i **Serier** varje serie som den senaste kontrollen läste: seriens etiketter, så som dess larm namnger dem, dess senaste värde, de kriterier den uppfyller och dess öppna incident eller larm. En serie som håller monitorns status visar **Håller statusen**. En monitor med många serier listar 50 av dem, de som håller statusen eller uppfyller ett kriterium först, och säger hur många det finns.

### Vad varje larm sparar

Varje larm eller incident som öppnas för en grupp sparar kontrollen som öppnade det bara för den gruppen: dess serie, dess punkter och sammanfattningen av utvärderingen. Ingen sparad kontroll är större än 256 KB, och loggarna för en kontroll som behövde kortas för att få plats säger det.

Larm och incidenter som öppnades före detta sparade alla grupper i utvärderingen, upp till tiotals megabyte vardera, på posten och igen på var och en av dess tillståndsändringar. Efter uppgraderingen kortar ett jobb som körs varje timme ned dem lite i taget och behåller varje posts egen grupp, tills inga finns kvar.

> [!NOTE]
> På en egen installation återanvänder PostgreSQL utrymmet som de nedkortade kontrollerna lämnar, men lämnar inte tillbaka det till disken. För att krympa databasen när de är nedkortade kör du `VACUUM FULL` på de största tabellerna i ett underhållsfönster, eftersom det låser varje tabell medan det skriver om den, eller använder `pg_repack`, som inte gör det.

### Utvärderingen av kriterier skiljer sig

- **Grupperade monitorer utvärderar alla kriterier.** Allvarlighetsnivåer kan därför utlösas för olika grupper samtidigt: med "Critical: större än 95" ovanför "Warning: större än 80" öppnar en värd på 96 % en kritisk varning medan en värd på 85 % öppnar en vanlig varning i samma kontroll. En värd som överskrider båda nivåerna får ändå exakt en varning, från det första kriteriet som matchar, så **sortera kriterierna med det allvarligaste först**. Nivåer är kriterier på samma mätvärde som bara skiljer sig i sina trösklar. Kriterier på olika mätvärden öppnar var sin egen varning: en värd som överskrider både sin CPU-tröskel och sin minneströskel i samma kontroll får två varningar.
- **Ogrupperade monitorer stannar vid det första kriteriet som matchar.** Bara det kriteriet utlöses, ännu ett skäl att lägga larmkriteriet ovanför det friska: ett brett friskt kriterium överst matchar i nästan varje kontroll och hindrar att larmkriteriet under det någonsin utvärderas.
- **En grupperad monitors status kommer tillbaka med de serier som ändrade den.** Monitorn har en enda status, som sätts av det första kriterium som matchar bland dem som ändrar statusen: ett kriterium som bara larmar sätter ingen. Ett kriterium som bara tar tillbaka den till dess **Standardstatus för övervakning** och inte öppnar något larm eller någon incident väntar på de serier som uppfyllde ett kriterium som sätter en annan status, och matchar när var och en av dem uppfyller det: en värd som aldrig var nära tröskeln tar inte tillbaka monitorn. Tills dess behåller monitorn sin status, även när inget kriterium som ändrar statusen matchar, så ett friskt kriterium en bit under tröskeln hindrar en serie som pendlar kring den från att växla statusen hela tiden. Varje series larm löses fortfarande var för sig.

| Värd | Disk använd | Critical (> 95) | Warning (> 80) | Varning som ges |
| --- | --- | --- | --- | --- |
| `prod-db-01` | 96 % | Ja | Ja | Critical |
| `prod-db-02` | 85 % | Nej | Ja | Warning |
| `prod-db-03` | 40 % | Nej | Nej | Ingen |

### Välj ett attribut att gruppera efter

Gruppera efter ett attribut som verkligen identifierar en separat sak som du skulle larma någon för: värdattributet för ett värdmätvärde i hela flottan, container- eller poddattributet för ett containermätvärde, monteringspunkts- eller enhetsattributet för ett filsystems- eller disk-I/O-mätvärde, gränssnittsattributet för ett nätverksmätvärde. Listrutan **Gruppera efter** fylls med de attribut som din collector faktiskt skickar, så välj från listan i stället för att skriva en nyckel för hand.

Gruppera inte ett mätvärde som redan är en enda skalär för hela systemet (en ledarflagga för hela klustret, en eftersläpning i schemaläggaren eller CPU:n på en enda värd i en monitor för en värd). Att gruppera sådana mätvärden ger exakt en serie och ändrar ingenting utom larmens titlar.

Grupperingsattributets värden finns också som [mallvariabler](/docs/monitor/incident-alert-templating) i titeln, beskrivningen och åtgärdsanteckningarna för larmet eller incidenten: gruppering efter `host.name` låter titeln lyda `Disk almost full on {{host.name}}`.

## Larma om ett PromQL-uttryck

Ett steg kan bevaka ett PromQL-uttryck i stället för mätvärdesfrågor: Prometheus frågespråk, över ditt projekts mätvärden, som på sidan [PromQL](/docs/telemetry/promql). Varje serie som uttrycket returnerar bedöms för sig, som serierna i en grupperad fråga: den öppnar sitt eget larm eller sin egen incident, som löses när serien återhämtar sig eller inte längre returneras.

:::steps
### Byt till PromQL

I **Mätvärde att bevaka** klickar du på **PromQL**. **Frågebyggare** tar dig tillbaka till mätvärdesfrågorna.

### Skriv uttrycket

Skriv det, till exempel `sum by (job) (rate(http_requests_total{status=~"5.."}[5m]))`, eller börja från **Lägg till ett mätvärdesnamn**. Diagrammet under ritar varje serie över tidsfönstret och säger vad som är fel med ett uttryck som inte körs, och [varför ett uttryck inte hittar något](/docs/telemetry/promql#när-en-fråga-inte-hittar-något).

### Bestäm regeln

I **När det ska larmas** väljer du under **Mätt som** hur varje serie mäts, och sedan ett **Tidsfönster**, ett **Villkor** och ett **Värde**, som för mätvärdesfrågor. Uttrycket utvärderas varje minut i fönstret, så **Varje värde (hela fönstret)** över **Senaste 5 minuterna** kräver att en serie överskrider i fem minuter, som `for: 5m` gör i en larmregel i Prometheus. Ett fönster på mer än en timme utvärderas i stället 30 till 60 gånger med lika stora mellanrum, ett dygns var 24:e minut: det som händer mellan två av dem syns inte.
:::

- **En jämförelse i uttrycket** behåller bara de serier den stämmer för: `rate(errors_total[5m]) > 0.1` returnerar serierna över 0.1 och inga andra. Klicka på **Flytta till När det ska larmas** för att göra den till regelns jämförelse, så att diagrammet visar varje serie och regeln bedömer var och en. Så länge jämförelsen står i uttrycket kräver **Varje värde (hela fönstret)** att den stämmer varje minut som utvärderas. En minut då den inte stämmer, fast data finns där, startar väntan på nytt och löser larmet, som i Prometheus, och monitorns logg nämner den minuten. En minut utan data gör ingetdera.
- **Varje serie bedöms vid varje kontroll.** En kontroll behåller upp till 60 000 datapunkter, till exempel dem från 1 000 serier över en timme eller från 12 000 över 5 minuter. När uttrycket returnerar fler behåller den först serierna med ett öppet larm eller en öppen incident, sedan de som uppfyller ett kriterium. Bara när redan dessa är för många utelämnas några av dem: inget öppnas eller löses för dem vid den kontrollen, och monitorns logg säger hur många de är. Aggregera då uttrycket med `sum by (...)`, lägg till etikettmatchare eller gör tidsfönstret kortare.
- **Gränserna för alla PromQL-frågor gäller**, över mätvärdena för de tjänster som monitorn nämner, eller för hela projektet när den inte nämner någon.
- **Dess diagram ritar uttrycket.** Kortet överst på monitorns sida **Översikt** ritar varje serie som uttrycket returnerar, och en incident eller ett larm som den öppnar ritar den enda serie som öppnade det, med kriteriets värde som en linje och sidan som larmar skuggad. De läser uttrycket som du får läsa det, med samma gränser som sidan [PromQL](/docs/telemetry/promql).
- **Dess statusändringar länkar till seriens loggar och spårningar.** **Visa orsak** på monitorns **Statustidslinje** och aviseringen om ändringen slutar med länkar till loggarna och spårningarna för den serie som satte statusen. Länkarna filtrerar efter de attribut som seriens etiketter kom från, så som loggar och spans sparar dem: `resource_host_name` är `resource.host.name`, och `job` är namnet på dess tjänst. En etikett som inte kommer från exakt ett attribut utelämnas: en som uttrycket skapade, som `label_replace` gör, en som bara mätvärden har, till exempel `le` och `quantile`, och en som två attribut med olika namn skapade. Varje länk säger vad den filtrerar efter och vad den utelämnar.
- **Avvikelsevillkoren erbjuds inte**: ett uttryck har ingen egen historik att jämföra med. Det har prognosvillkoren.

## Felsökning

:::details Diagrammet visar ett överskridande, men monitorn varnade inte
Kontrollera först **Mätt som**: **Varje värde (hela fönstret)** matchar bara när varje datapunkt i tidsintervallet överskrider värdet, och **Genomsnittet** jämnar ut en kort topp. **Varje värde (hela fönstret)** väntar också tills en serie har data för hela tidsintervallet, så en värd eller deployment som just har börjat skicka data bedöms inte än. Kontrollera sedan att regeln läser den fråga eller formel som du menar (`a` är inte formeln `c`) och att **Värde** är i den enhet du tror.
:::

:::details Mätvärdet slutade komma och ingenting hände
Ett tidsintervall utan datapunkter är inte ett värde på 0. Med **Om det inte finns några data** på standardvärdet, **Ingenting**, matchar regeln inte. Ställ in det på **Larma, som om den matchade** under **Fler fält** i **När det ska larmas** för att larma om tystnad.
:::

:::details Jag får ett larm för hela flottan
Frågan har ingen **Gruppera efter**, så alla värdar slås ihop till ett tal. Gruppera frågan efter värd-, container- eller monteringspunktsattributet (se [Larm per serie](#larm-per-serie-group-by)).
:::

:::details Ett avvikelsekriterium utlöses aldrig
Det lär sig fortfarande: timmen i veckan som det jämför med har ännu inte två veckors historik. En fråga som är filtrerad eller grupperad på ett attribut lär sig av sin egen serie, så en ny värd eller pod måste lära sig, oavsett hur länge metriken har rapporterats. En percentil av ett histogram, om den inte är av en `_bucket`-metrik från Prometheus, fortsätter att lära sig för alltid, och det gör även en summa, ett antal eller en fråga på ett histogram som är filtrerade eller grupperade på ett attribut om dina metriker sparas i under två veckor: det finns ingen historik att jämföra dem med.
:::

## Nästa steg

:::cards
- [Incident- och larmmallar](/docs/monitor/incident-alert-templating): Lägg in värdnamnet och värdet i larmens titlar.
- [Loggövervakning](/docs/monitor/logs-monitor): Varnas om loggvolym och logginnehåll, per grupp.
- [Värdövervakning](/docs/monitor/host-monitor): Färdiga kontroller av CPU, minne och disk för dina värdar.
- [OpenTelemetry](/docs/telemetry/open-telemetry): Skicka mätvärden till OneUptime.
:::
