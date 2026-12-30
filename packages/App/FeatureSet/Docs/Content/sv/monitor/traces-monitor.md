# Spårningsövervakning

En spårningsmonitor räknar inom ett tidsfönster de spans som dina tjänster skickar till OneUptime och som matchar dina filter (span-namn, status, tjänst, attribut). När antalet uppfyller dina kriterier ändrar den monitorns status, skapar ett larm eller deklarerar en incident. Använd den för att varnas om misslyckade förfrågningar till en slutpunkt, en ökning av fel-spans eller en tjänst som har slutat skicka spårningar.

:::cards
- [Skapa monitorn](#skapa-en-spårningsmonitor): Välj vilka spans som räknas och när du ska varnas.
- [Span-statuskoder](#span-statuskoder): Vad OK, ERROR och UNSET betyder, och vad du ska filtrera på.
- [Så utvärderas den](#så-utvärderas-den): Tidsfönstret, räkningen och cykeln på en minut.
- [Kriterier](#kriterier): Tröskelvärden, avvikelsedetektering och standardvärdena.
:::

## Så fungerar det

```mermaid title="Varje minut räknar och kontrollerar en spårningsmonitor"
flowchart TB
    App["Dina tjänster"] -->|OpenTelemetry| Store[("Spans i OneUptime")]
    Store --> Count["Räkna matchande spans<br/>i tidsfönstret"]
    Count --> Check{"Kriterier uppfyllda?"}
    Check -->|"Första träff"| Act["Ändra status,<br/>larm eller incident"]
    Check -->|Inget| Default["Standardstatus"]
```

Varje minut räknar OneUptime de spans som matchar monitorns filter och startade inom dess tidsfönster. Antalet jämförs med monitorns kriterier uppifrån och ned, och det första kriteriet som matchar avgör vad som händer. När inget matchar går monitorn tillbaka till sin standardstatus.

## Innan du börjar

- Dina tjänster skickar spårningar till OneUptime via OpenTelemetry. Se [OpenTelemetry](/docs/telemetry/open-telemetry).
- Slå upp det exakta namnet på den span som du vill övervaka i spårningsutforskaren: span-namn bestäms av din instrumentering, till exempel `POST /api/checkout` eller `GET`.

## Skapa en spårningsmonitor

:::steps
### Börja en ny monitor

Gå till **Monitorer** och klicka på **Skapa monitor**. Eller filtrera i spårningsutforskaren de spans du vill få veta om och klicka på **Skapa monitor** (klockan) i dess verktygsfält: den nya monitorn bevakar från början utforskarens tjänster, statusar, spannamn och attribut. En tjänsts flik **Spår** har samma knapp, och dess monitor bevakar den tjänsten.

### Välj Traces

Under **Monitortyp** klickar du på **Fler monitortyper** och väljer **Spår** under **Telemetri**, eller skriver `traces` i sökrutan. Ange ett **Namn** och klicka sedan på **Nästa**.

### Välj vad monitorn ska berätta om

Under **Vad ska den här övervakningen berätta om?** väljer du **För många misslyckade förfrågningar** eller **Förfrågningar uteblir**. Varje val fyller i de spans som ska bevakas och regeln, som du kan ändra längre ned. Välj **Något annat** för att ställa in dem själv.

### Välj vilka spans som ska räknas

I **Spans att bevaka** anger du **Span-status** och **Spannamnet innehåller**. Ett filter som du lämnar tomt matchar alla spans. **Matchande spans** under filtren visar de spans som de matchar just nu.

### Begränsa dem (valfritt)

Öppna **Fler fält** för att filtrera efter telemetritjänst, infrastrukturentitet eller attribut, för att bara räkna de spans som tog minst en viss tid, eller för att utlösa ett larm per värde av ett attribut med **Gruppera efter attribut**.

### Säg när det ska larmas

I **När det ska larmas** väljer du ett **Villkor**, **Antal spans** och ett **Tidsfönster**. Meningen under dem upprepar regeln med vanliga ord. Diagrammet under den räknar de matchande spans i varje fönster under de senaste timmarna, ritar regelns tal som en linje och berättar hur ofta regeln skulle ha larmat. Dess knapp föreslår ett tal som regeln inte skulle ha passerat under den tiden.

### Välj vad som händer

I **Vad som händer** väljer du **Skapa ett larm**, **Deklarera en incident** eller **Båda**, och ger det en titel och en allvarlighetsgrad. Medan regeln matchar visar monitorn statusen under **Fler fält**; när den slutar matcha går monitorn tillbaka till sin standardstatus, och larmet eller incidenten löser sig själv.

### Skapa monitorn

Klicka på **Skapa monitor**. Monitorn öppnas på sin sida **Översikt**, och dess första utvärdering körs inom en minut.
:::

> [!TIP]
> För att få veta när en AI-funktion svarar dåligt (misslyckade, nekade, avbrutna, tomma, flaggade eller långsamma svar) väljer du i stället **AI / LLM** under **Telemetri**. Den monitorn läser AI-anropen i dina spårningar åt dig, utan span-filter att skriva. Se [AI- / LLM-observerbarhet](/docs/telemetry/ai-llm-observability#få-veta-när-ain-svarar-dåligt).

## Vad den frågar efter

| Fält | Vad det matchar | Standard |
| --- | --- | --- |
| **Span-status** | Spans med någon av de valda statusarna: **Ej angiven**, **Ok** eller **Fel**. | Tomt: alla statusar |
| **Spannamnet innehåller** | Spans vars namn innehåller denna text, utan skillnad på versaler och gemener. | Tomt: alla spans |
| **Tidsfönster** (i **När det ska larmas**) | Spans som startade de senaste 5 sekunderna upp till de senaste 24 timmarna. | **Senaste 5 minuterna** |
| **Filtrera efter tjänst** (under **Fler fält**) | Spans från någon av de valda tjänsterna. | Tomt: alla tjänster |
| **Filtrera efter infrastrukturenhet** (under **Fler fält**) | Spans från någon av de valda värdarna, poddarna, containrarna och andra entiteterna. | Tomt: alla entiteter |
| **Filtrera efter attribut** (under **Fler fält**) | Spans vars attribut uppfyller alla villkor. Varje villkor har en egen operator, som "är lika med" eller "innehåller". | Tomt: inga villkor |
| **Tar minst (ms)** (under **Fler fält**) | Spans som tog så här lång tid eller längre, i millisekunder, till exempel 5000 för en kallstart på fem sekunder. | Tomt: valfri varaktighet |
| **Gruppera efter attribut** (under **Fler fält**) | Inget filter: ett antal, och ett larm eller en incident, per kombination av de här attributens värden. Se [Ett larm per grupp](#ett-larm-per-grupp). | Tomt: alla matchande spans räknas tillsammans |

Alla filter som du anger måste matcha för att en span ska räknas. De spans som ligger bakom ett larm eller en incident som monitorn öppnar listas med samma filter, med **Tar minst (ms)** inräknat som ett filter på **Varaktighet**, så det är de spans som den räknade.

### Span-statuskoder

- **OK** – Operationen markerades uttryckligen som lyckad av applikationskod eller en spårningspipeline
- **ERROR** – Operationen stötte på ett fel
- **UNSET** – Ingen felstatus angavs. Detta är OpenTelemetrys standardstatus

UNSET betyder inte att data saknas. OpenTelemetry-instrumentering sätter ERROR när en operation misslyckas och lämnar lyckade spans som UNSET, så hos en frisk tjänst är de flesta spans UNSET. OneUptime visar dem i grönt som "Unset (no error)". Att registrera ett undantag ändrar inte en spans status, så en UNSET-span kan ändå ha undantag; de listas tillsammans med spanen. Filtrera på ERROR för att varna om fel. Välj både OK och UNSET för att räkna alla spans som inte misslyckades.

Om du vill att lyckade förfrågningar ska visas som OK, lägger du till en spårningspipeline under **Spår > Inställningar > Pipelines** med filtervillkoret **Status = Ej angiven** och en **Status-ommappare** som mappar `http.response.status_code`-värden, till exempel `200`, till Ok.

## Så utvärderas den

- **Varje minut.** En spårningsmonitor kontrolleras inte av sonder, så den har inget intervall att ange och ingen sida **Sonder och intervall**.
- **Ett tal per utvärdering.** Monitorn räknar de spans som matchar alla filter och startade inom **Tidsfönster** före utvärderingen. Med **Senaste 5 minuterna** ser varje utvärdering fem minuter bakåt, så fönstren för utvärderingar i följd överlappar. Ett span räknas efter när det startade, men kommer in först när det har avslutats: välj ett fönster som är längre än de långsammaste förfrågningarna du vill upptäcka.
- **Inga spans är ett antal på 0.** En tjänst som slutar skicka spårningar ger 0, och det är vad **Förfrågningar uteblir** letar efter.
- **OneUptimes eget avbrott är inte tystnad.** Så länge tidsfönstret innehåller tid då OneUptime självt inte tog emot data (det startade om, uppgraderades eller arbetade ikapp en eftersläpning) väntar kontrollen: statusen ändras inte, och ingen incident eller larm öppnas eller löses. Se [När OneUptime inte tar emot data](/docs/monitor/when-oneuptime-is-not-receiving).
- **Kriterier uppifrån och ned.** Det första kriteriet som matchar avgör, så lägg det allvarligaste överst.

Varje statusändring registreras med sin orsak på monitorns **Statustidslinje**.

## Ett larm per grupp

Med **Gruppera efter attribut** angivet räknar monitorn de matchande spansen per kombination av attributens värden, och varje grupp utlöser sitt eget larm eller sin egen incident och löser det på egen hand. En mobilapps rekommendation **Device Stopped Reporting** grupperar efter `resource.app.installation.id`, en grupp per installation av appen.

En enhet som slutar skicka spans lämnar ingen span i fönstret att bilda en grupp av. Därför räknar en grupperad monitor vars regel kan matcha när det inte finns några spans, till exempel **Färre än** `1`, också som 0 varje grupp som skickade spans veckan före fönstret men inga i det. En grupp som har varit tyst längre än den veckan faller bort, och dess larm löses.

När ingen av grupperna skickar en span har hela appen tystnat, inte en enhet: ingen grupp larmar, och de öppna larmen förblir öppna tills det kommer spans. En ogrupperad monitor, till exempel **App Stopped Reporting**, larmar om det. Varje grupp bedöms vid varje kontroll, upp till 10 000 som har skickat spans och 10 000 som har tystnat. Är de fler öppnas eller löses inget för resten vid den kontrollen, och monitorns logg säger hur många de är: begränsa monitorns filter, eller gruppera efter attribut med färre värden.

## Kriterier

En spårningsmonitors kriterier har en enda **Filtertyp**: **Antal spans**, antalet spans som matchade i fönstret. **När det ska larmas** ställer in ett kriterium, vars **Villkor** är **Fler än**, **Minst**, **Färre än**, **Högst**, **Exakt**, **Ovanligt hög**, **Ovanligt låg** eller **Ovanligt hög eller låg**. För flera kriterier, eller ett med mer än ett filter, klickar du på **Redigera som egna kriterier** under **Fler fält** i **Vad som händer**: varje kriterium där har ett **Filtervillkor** och, för ett tröskelvillkor, ett **Värde**.

| Filtervillkor | Matchar när antalet spans är… |
| --- | --- |
| **Större än** | över värdet |
| **Större än eller lika med** | lika med värdet eller högre |
| **Mindre än** | under värdet |
| **Mindre än eller lika med** | lika med värdet eller lägre |
| **Lika med** | exakt värdet |
| **Onormalt hög** | över det förväntade intervallet för den här timmen i veckan |
| **Onormalt låg** | under det intervallet |
| **Avvikande** | utanför det intervallet, åt vilket håll som helst |

Avvikelsevillkoren har inget **Värde**. Välj en **Känslighet** (Låg, Medel, som är standard, eller Hög) och, i de egna kriterierna, ett **Baslinjefönster** på 14 (standard), 28, 60 eller 90 dagar. OneUptime gör om antalet till en takt per minut och jämför den med fönster av samma längd runt samma tidpunkt i tidigare veckor, så långt tillbaka som **Baslinjefönster** räcker; det som händer nu ingår aldrig i jämförelsen. Baslinjen räknar med alla monitorns filter, även dess filter på spannamn och attribut. En monitor med något av dem behöver de lagrade spannen för mer än två veckor: där de sparas kortare tid fortsätter kriteriet att lära sig och löser aldrig ut. Minuter utan spann räknas också, så en tjänst som ofta är tyst räknas inte som ovanligt låg bara för att den är tyst. Ett fönster räknas som ovanligt högt bara mot fönstren som innehöll spann, och bara med minst 20, 10 eller 5 spann vid känsligheten Låg, Medel eller Hög, så varken ett jobbs vanliga skur eller en tyst tjänsts första spann löser ut det. Tills monitorns tjänster har två veckors historik lär sig kriteriet fortfarande och löser inte ut.

En spårningsmonitor som skapats i Skapa monitor börjar med regeln för det du valde under **Vad ska den här övervakningen berätta om?**:

| Val | Regel | Vad som händer |
| --- | --- | --- |
| **För många misslyckade förfrågningar** | **Span-status** **Fel**, **Fler än** `10` under **Senaste 5 minuterna** | Skapar ett larm, som löser sig själv |
| **Förfrågningar uteblir** | **Exakt** `0` under **Senaste 10 minuterna** | Deklarerar en incident, som löser sig själv |

En spårningsmonitor som skapats via API:et eller Terraform har bara de kriterier du ger den. Utan kriterier bedöms den aldrig och stannar i den status den började i. De här två är en början:

| Kriterium | Filter | Effekt |
| --- | --- | --- |
| Kontrollera om … är offline | **Antal spans** **Lika med** `0` | Markerar monitorn som offline och deklarerar en incident, som löses automatiskt |
| Kontrollera om … är online | **Antal spans** **Större än** `0` | Markerar monitorn som online |

## Genomgånget exempel: misslyckade checkout-förfrågningar

På fem minuter registrerar checkout-tjänsten 1 200 spans med namnet `POST /api/checkout`: 1 150 UNSET, 20 OK och 30 ERROR. Samma monitor räknar mycket olika tal beroende på **Span-status**:

| Span-status | Span Count | Vad det mäter |
| --- | --- | --- |
| **Fel** | 30 | Förfrågningar som misslyckades |
| **Ok** | 20 | Bara de förfrågningar som din kod markerade som lyckade |
| **Ej angiven** och **Ok** | 1 170 | Alla förfrågningar som inte misslyckades |
| Tomt | 1 200 | Alla förfrågningar |

För att bli larmad när fler än 10 checkout-förfrågningar misslyckas på fem minuter:

- **Spannamnet innehåller**: `POST /api/checkout`
- **Tidsfönster**: **Senaste 5 minuterna**
- **Span-status**: **Fel**
- **När det ska larmas**: **Fler än** `10`
- **Vad som händer**: **Deklarera en incident**

Med 30 misslyckade förfrågningar matchar regeln och incidenten deklareras. När fem minuter har gått med 10 eller färre fel slutar regeln matcha, monitorn är online igen och incidenten löser sig själv.

## Felsökning

:::details Monitorn räknar inga spans för min slutpunkt
**Spannamnet innehåller** jämförs med spanens namn, och instrumentering namnger ofta server-spans efter routen (`POST /api/checkout`) eller bara efter metoden (`GET`). Leta upp det exakta namnet i spårningsutforskaren. Öppna sedan monitorns sida **Kriterier** (under **Konfiguration**) och klicka på **Redigera kriterier**: **Matchande spans** visar vad filtren matchar just nu.
:::

:::details Lyckade förfrågningar räknas inte när jag filtrerar på Ok
De flesta instrumenteringar lämnar lyckade spans som UNSET, inte OK (se [Span-statuskoder](#span-statuskoder)). Välj både **Ej angiven** och **Ok**, eller lägg till spårningspipelinen som beskrivs där.
:::

:::details En span har ett undantag men räknas inte som fel
Att registrera ett undantag ändrar inte en spans status. Filtrera på **Fel**, eller använd en [undantagsmonitor](/docs/monitor/exceptions-monitor) för att varnas om själva undantagen.
:::

:::details Ett avvikelsekriterium utlöses aldrig
Det lär sig fortfarande: monitorns tjänster har ännu inte två veckors historik inom **Baslinjefönster**, eller så filtrerar monitorn på spannamn eller attribut och dess spann sparas inte i mer än två veckor. På en monitor med **Gruppera efter attribut** matchar avvikelsevillkor aldrig; använd ett tröskelvärde där.
:::

## Nästa steg

:::cards
- [Undantagsövervakning](/docs/monitor/exceptions-monitor): Varnas om de undantag som dina tjänster registrerar.
- [Loggövervakning](/docs/monitor/logs-monitor): Varnas om loggvolym och logginnehåll.
- [Söksyntax](/docs/telemetry/search-syntax): Hitta span-namn och spannstatusar i spårningsutforskaren.
- [Incident- och larmmallar](/docs/monitor/incident-alert-templating): Skriv användbara titlar och beskrivningar för larm.
:::
