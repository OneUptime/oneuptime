# Metrik-monitor

En metrik-monitor forespørger de metrikker, dine applikationer og din infrastruktur sender til OneUptime, kombinerer dem med formler, når du har brug for et forhold eller en sum, og sammenligner resultatet med dine kriterier over et glidende tidsinterval. Brug den til anmodningsrater, fejlforhold, kødybder, CPU, hukommelse og disk (enhver numerisk serie), med én advarsel pr. vært eller pr. container, når du grupperer den.

:::cards
- [Opret monitoren](#opret-en-metrik-monitor): Forespørgsler, formler, et tidsinterval og kriterier.
- [Sådan evalueres den](#sådan-evalueres-den): Datapunkter, formler og kriteriernes aggregering.
- [Gennemgået eksempel](#gennemgået-eksempel-en-voksende-kø): De samme data under hver aggregering.
- [Advarsler pr. serie](#advarsler-pr-serie-group-by): Én advarsel pr. vært, container eller monteringspunkt.
:::

## Sådan virker det

```mermaid title="Fra metrikforespørgsler til en status, hvert minut"
flowchart TB
    Src["Applikationer og værter"] -->|OpenTelemetry| Store[("Metrikker i OneUptime")]
    Store --> Query["Forespørgsler a, b<br/>ét datapunkt pr. interval"]
    Query --> Formula["Formler, såsom a / b * 100"]
    Formula --> Reduce["Kriteriets aggregering<br/>Gennemsnit, Maksimum, Any Value"]
    Reduce --> Check{"Betingelse opfyldt?"}
    Check -->|Ja| Act["Skift status,<br/>advarsel eller hændelse"]
```

Hvert minut kører OneUptime hver af monitorens metrikforespørgsler over dens tidsinterval. En forespørgsel returnerer ét datapunkt pr. tidsinterval, og formler kombinerer forespørgslerne interval for interval. Hvert kriterium reducerer derefter datapunkterne fra den forespørgsel eller formel, det tjekker (til deres gennemsnit, deres maksimum eller en test af hvert punkt), og sammenligner resultatet med sin tærskel.

## Før du starter

- Dine applikationer eller din infrastruktur sender metrikker til OneUptime via OpenTelemetry. Se [OpenTelemetry](/docs/telemetry/open-telemetry).
- Kend metrikkens navn og de attributter, du vil filtrere eller gruppere på. Listerne **Metrik** og **Gruppér efter** tilbyder kun navne og attributter, som OneUptime har modtaget.

## Opret en metrik-monitor

:::steps
### Start en ny monitor

Gå til **Monitorer**, og klik på **Opret monitor**. Eller byg i metrics-explorer det diagram, du vil holde øje med, og klik på **Opret monitor fra denne visning**: den nye monitor starter med dens forespørgsler.

### Vælg Metrics

Under **Monitortype** klikker du på **Flere monitortyper** og vælger **Metrikker** under **Telemetri**, eller du skriver `metrics` i søgefeltet. Angiv et **Navn**, og klik derefter på **Næste**.

### Tilføj metrikforespørgslerne

I **Metrik at holde øje med** vælger du en **Metrik**, og hvordan den aggregeres med **Aggreger efter**. Åbn **Filtre og gruppering** for at filtrere efter attributter eller gruppere med **Gruppér efter**. Klik på **Tilføj metrik** for endnu en forespørgsel eller på **Tilføj formel** for at kombinere dem. Diagrammet under forespørgslerne viser de seneste timer med reglens værdi som en rød linje, så du kan se de værdier, reglen vil tjekke.

### Sig, hvornår der skal advares

I **Hvornår der advares** vælger du under **Målt som**, hvordan metrikken måles, og derefter et **Tidsvindue**, en **Betingelse** og en **Værdi**. Når trinnet har mere end én forespørgsel eller formel, vælger du også den **Metrik**, reglen læser. Sætningen under dem gentager reglen med almindelige ord.

### Vælg, hvad der sker

I **Hvad der sker** vælger du **Opret en advarsel**, **Erklær en hændelse** eller **Begge**, og giver den en titel og en alvorlighed. Mens reglen matcher, viser monitoren statussen under **Flere felter**; når den holder op med at matche, går monitoren tilbage til sin standardstatus, og advarslen eller hændelsen løser sig selv.

### Opret monitoren

Klik på **Opret monitor**. Monitoren åbner på sin side **Oversigt**, og dens første evaluering kører inden for et minut. Kortet øverst på siden viser det, monitoren tjekker, som den læser det, over de seneste tre timer: hvert kriteriums værdi er en linje hen over den forespørgsel eller formel, det sammenligner med, siden, der udløser en advarsel, er skraveret, og monitorens statusændringer samt de hændelser og advarsler, den opretter, er markeret på tidslinjen, så du kan se, hvor tæt metrikken er på at udløse en advarsel. Vælg et andet tidsinterval, træk hen over et diagram for at zoome ind, eller skift og tilføj metrikker direkte der; en værdi på en sum eller et antal tegnes på intervaller, hvis punkter er et minut lange, sådan som monitoren tæller dem.
:::

## Hvad den forespørger

### Metrikforespørgsler

| Felt | Hvad det gør | Standard |
| --- | --- | --- |
| **Metrik** | Den metrik, der forespørges. | Påkrævet |
| **Aggreger efter** | Hvordan værdierne i hvert tidsinterval kombineres til ét datapunkt: Gns., Sum, Min, Max, Antal eller en percentil (P50, P75, P90, P95 eller P99). | Gns. |
| **Filtrer efter attributter** (under **Filtre og gruppering**) | Kun serier, hvis attributter opfylder disse betingelser. | Intet filter |
| **Gruppér efter** (under **Filtre og gruppering**) | Én serie pr. unik værdi af disse attributter (se [Advarsler pr. serie](#advarsler-pr-serie-group-by)). | Én serie |

Hver forespørgsel og formel får en variabel (`a`, `b`, `c` og så videre) i den rækkefølge, du tilføjer dem. Et kriterium nævner den forespørgsel eller formel, det sammenligner, ved denne variabel, og gemmes ikke, når monitoren ikke har nogen med det navn. En monitor, der blev gemt, før OneUptime kontrollerede det, kan stadig have et sådant kriterium: Det bedømmes i stedet efter den første forespørgsel, og monitorens side og loggen over dens kontroller siger det, indtil du vælger en anden.

### Formler

En formel kombinerer forespørgselsvariabler med `+`, `-`, `*`, `/`, `%`, `^` og parenteser, interval for interval. Du kan skrive variablerne med eller uden et `$` foran:

- `a / b * 100`: den andel af `b`, som `a` udgør, i procent
- `a + b`: to metrikker lagt sammen
- `a - b`: forskellen mellem dem

### Glidende tidsvindue

**Tidsvindue** i **Hvornår der advares** bestemmer, hvor langt hver evaluering kigger tilbage: **Seneste 1 minut**, **Seneste 5 minutter**, **Seneste 10 minutter**, **Seneste 15 minutter**, **Seneste 30 minutter**, **Seneste 1 time**, **Seneste 2 timer**, **Seneste 3 timer**, **Seneste 6 timer**, **Seneste 12 timer**, **Seneste 24 timer**, **Seneste 2 dage**, **Seneste 3 dage**, **Seneste 7 dage**, **Seneste 14 dage**, **Seneste 30 dage**, **Seneste 60 dage**, **Seneste 90 dage**, **Seneste 180 dage** eller **Seneste 365 dage**.

Jo længere vinduet er, jo bredere er hvert tidsinterval, så ét datapunkt står for mere tid:

| Tidsvindue | Ét datapunkt pr. |
| --- | --- |
| Seneste 1 minut til Seneste 3 timer | minut |
| Seneste 6 timer, Seneste 12 timer | 5 minutter |
| Seneste 24 timer | 15 minutter |
| Seneste 2 dage, Seneste 3 dage | 30 minutter |
| Seneste 7 dage | time |
| Seneste 14 dage, Seneste 30 dage | dag |
| Seneste 60 dage til Seneste 180 dage | uge |
| Seneste 365 dage | måned |

## Sådan evalueres den

- **Hvert minut.** En metrik-monitor tjekkes ikke af sonder, så den har intet interval at angive og ingen side **Sonder og interval**.
- **Først forespørgsler, så formler.** Hver forespørgsel returnerer ét datapunkt pr. tidsinterval i tidsintervallet ved hjælp af sin **Aggreger efter**. Formler beregnes for hvert interval ud fra forespørgslernes datapunkter. En forespørgsel, der tæller, hvad der skete, summen eller antallet af en tæller eller et histogram, tæller 0 i et interval, den intet datapunkt har i, når intervallet har været slut i et minut, så en fejlandel er 0% dér, hvor intet fejlede. En måler, et gennemsnit eller en percentil uden datapunkt er ukendt, og formlen udelader det interval.
- **Derefter reglens mål.** Reglen reducerer datapunkterne for sin metrik til det, den sammenligner med sin værdi, som **Målt som** siger:

| Målt som | I de egne kriterier | Betingelsen tjekkes mod… |
| --- | --- | --- |
| Gennemsnittet | Gennemsnit | gennemsnittet af datapunkterne |
| Summen | Sum | summen af datapunkterne |
| Den højeste værdi | Maximum Value | det højeste datapunkt |
| Den laveste værdi | Minimum Value | det laveste datapunkt |
| Hver værdi (hele vinduet) | All Values | hvert datapunkt: de skal alle opfylde betingelsen og dække hele tidsintervallet |
| En vilkårlig værdi (på et vilkårligt tidspunkt) | Any Value | hvert datapunkt: det er nok, at ét af dem opfylder betingelsen |

- **Kriterier fra top til bund.** På en monitor uden Group By afgør det første kriterium, der matcher, så sæt det alvorligste øverst. En grupperet monitor tjekker alle kriterier for hver serie (se [Evalueringen af kriterier er anderledes](#evalueringen-af-kriterier-er-anderledes)).
- **Ingen data er ikke nul.** Når forespørgslen ikke returnerer nogen datapunkter i tidsintervallet, gør reglen det, som **Hvis der ikke er data** siger, under **Flere felter** i **Hvornår der advares**: **Intet** (standard: reglen matcher ikke), **Tæl det som nul** eller **Advar, som om den matchede**. Et histograms gennemsnit og percentiler har intet datapunkt, så længe intet måles: en tjeneste uden forespørgsler har ingen svartid.
- **En serie, der slutter, er ingen data.** Når en collectors Prometheus-receiver ikke længere kan læse en serie, fordi dens scrape fejlede eller serien er forsvundet, sender den en staleness-markør: et datapunkt uden værdi. Serien slutter der. En markør er aldrig en værdi på 0: et interval, der kun rummer markører, har intet datapunkt, og en markør ved siden af faktiske værdier ændrer ingen af dem. Derfor udløser en mislykket scrape aldrig en regel, der advarer under en tærskel, og en regel, der advarer om stilhed, udløses, så snart tidsintervallet ikke rummer andet end markører.
- **Hver værdi kræver hele tidsintervallet.** En serie opfylder først en regel målt som **Hver værdi (hele vinduet)**, når dens datapunkter dækker tidsintervallet, fra starten til nu, uden et hul på mere end ét manglende datapunkt. Data, der bliver ved med at ankomme forsinket – CloudWatchs, eller data fra en collector, hvis ur går bagud – tæller så langt, som de rækker, og advarslen eller hændelsen viser, hvor forsinket de ankommer. En vært, container eller deployment, der lige er begyndt at sende data, eller som har været stille et stykke tid, venter, til den har data for et helt tidsinterval, og evalueringsloggen viser, hvor langt den er nået: `Waiting for 15 minutes of data: 2 of 15 minutes so far`. En serie, hvis advarsel eller hændelse allerede er åben, bedømmes kun på sine datapunkter, så et kort hul i dens data løser den ikke. Når metrikken rapporterer sjældnere, end tidsintervallet er langt, tæller et enkelt datapunkt for hele intervallet, når det er et par minutter gammelt; for at bedømme, hvor længe en værdi varer, skal tidsintervallet være mindst to rapporteringsintervaller langt.
- **OneUptimes egen nedetid er ikke stilhed.** Så længe tidsintervallet rummer tid, hvor OneUptime selv ikke modtog data (det genstartede, blev opgraderet eller indhentede et efterslæb), venter tjekket: statussen ændres ikke, og ingen hændelse eller advarsel åbnes eller løses, uanset hvad **Hvis der ikke er data** siger. Se [Når OneUptime ikke modtager data](/docs/monitor/when-oneuptime-is-not-receiving).
- **En kontrol har grænser.** En monitor kan have op til 50 forespørgsler og 50 formler, en forespørgsel op til 50 filtre på attributter, og et filter kan lede efter en tekst på op til 2.000 tegn. Forespørgslerne i én kontrol har fire et halvt minut tilsammen, og det, de finder, kan fylde op til 384 MB hukommelse: som regel nok til to forespørgsler på 100.000 datapunkter hver med en formel over dem. En monitor, der overskrider en af disse grænser, bedømmes ikke: Den åbner og løser ingenting, og dens logs fortæller, hvilken grænse det er. Varer det en time, får monitorens ejere besked én gang. Filtrer så forespørgslerne, gruppér efter færre attributter, eller fordel dem på flere monitorer. På en server, du selv hoster, giver `TELEMETRY_MONITOR_EVALUATION_MAX_MEGABYTES_PER_CHECK` i [indstillingerne](/docs/self-hosted/settings-reference) en kontrol mere hukommelse.

## Kriterier

Disse monitorer evaluerer altid **Metrikværdi**: den aggregerede værdi af den konfigurerede metrikforespørgsel eller formel. **Hvornår der advares** opretter ét kriterium ud fra **Målt som**, **Tidsvindue**, **Betingelse** og **Værdi**. Når metrikken har en enhed, vælger du værdiens enhed ved siden af den. Dens **Betingelse** er **Over**, **På eller over**, **Under**, **På eller under**, **Præcis**, **Alt andet end**, **Usædvanligt høj**, **Usædvanligt lav**, **Usædvanligt høj eller lav**, **Forventes at stige over** eller **Forventes at falde under**. For flere kriterier, f.eks. alvorlighedsbånd, klikker du på **Rediger som egne kriterier** under **Flere felter** i **Hvad der sker**: hvert kriterium der har en **Metrik**, en **Aggregering**, en **Betingelse** og en **Tærskel**.

| Betingelse | Matcher, når værdien er… |
| --- | --- |
| **Større end** | over tærsklen |
| **Større end eller lig med** | lig med tærsklen eller derover |
| **Mindre end** | under tærsklen |
| **Mindre end eller lig med** | lig med tærsklen eller derunder |
| **Lig med** | præcis tærsklen |
| **Ikke lig med** | alt andet end tærsklen |
| **Unormalt høj** | over det forventede interval for denne time på ugen |
| **Unormalt lav** | under det interval |
| **Unormal** | uden for det interval, i begge retninger |
| **Forventes at stige over** | er på vej over tærsklen: tendensen er over den ved udgangen af **Tidshorisont** |
| **Forventes at falde under** | er på vej under tærsklen, ved udgangen af **Tidshorisont** |
| **Har ingen data** | fraværende: forespørgslen sendte intet i vinduet |
| **Har data** | til stede: forespørgslen sendte noget i vinduet |

Anomalibetingelserne har ingen tærskel. **Hvornår der advares** viser i stedet **Følsomhed** (Lav, Middel, som er standard, eller Høj), og de egne kriterier også et **Baseline-vindue** (14 dage, som er standard, 28, 60 eller 90), og hvert datapunkt sammenlignes med samme time på ugen på tidligere dage, så langt tilbage som det vindue rækker. Det, der sker nu, indgår aldrig i den sammenligning, så en ændring, der varer ved, bliver ved med at advare, indtil den en uge senere er kommet med i de tidligere dage. Indtil den time på ugen har to ugers historik, er kriteriet stadig ved at lære og giver ingen advarsler.

Prognosebetingelserne sammenligner, hvor metrikken er på vej hen, med tærsklen, så en disk, der fyldes lidt hver dag, advarer dage før, den er fuld. Hvert tjek trækker en ret linje gennem hver series datapunkter i **Tidsvindue** og følger den så langt frem, som **Tidshorisont** angiver, fra 1 time til 30 dage: en uge, medmindre du ændrer det. Kriteriet matcher, når linjen er forbi tærsklen ved udgangen af den tid, og dens hændelse fortæller, hvor metrikken er på vej hen, og hvornår den krydser tærsklen. Vælg et langt vindue, fx **Seneste 7 dage**, så linjen følger, hvordan metrikken vokser, og ikke dens daglige udsving. En serie forudsiges, når dens data dækker halvdelen af vinduet, og ikke længere, når dens data holder op med at komme. For at blive advaret, før et filsystem bliver fuldt, så overvåg `system.filesystem.utilization` med Max, grupperet efter vært og monteringspunkt, og advar, når det forventes at stige over 90 % inden for 7 dage.

Hvad et datapunkt sammenlignes med, afhænger af forespørgslen:

- **Dens tjenester.** En monitor, der navngiver tjenester, sammenlignes kun med de tjenester. En, der ikke navngiver nogen, sammenlignes med alle tjenester, der rapporterer metrikken.
- **Et gennemsnit, minimum, maksimum eller percentil af en almindelig metrik** sammenlignes med metrikkens metrikker, så langt tilbage som **Baseline-vindue** rækker.
- **En sum eller en optælling og enhver forespørgsel på et histogram** sammenlignes med forespørgslens egne datapunkter, og det gør en percentil af metrikken `_bucket` fra et Prometheus-histogram også. Datapunkterne gemmes lige så længe som dine metrikker, så sammenligningen rækker ikke længere tilbage end det: 15 dage, medmindre du har ændret det.
- **En forespørgsel, der er filtreret eller grupperet efter en attribut,** sammenlignes med sine egne datapunkter, hver serie med sine egne, så en vært bedømmes ud fra, hvad netop den vært gør. De rækker så langt tilbage, som dine metrikker gemmes. Er det under to uger, sammenlignes et gennemsnit, et minimum, et maksimum eller en percentil i stedet med alle serier i dens tjenester, hvilket kun bemærker en ændring, der er stor nok til at forlade dem alles område, og en sum, en optælling eller en forespørgsel på et histogram bliver ved med at lære. En percentil af et histogram bliver altid ved med at lære, medmindre den er af en `_bucket`-metrik fra Prometheus. En monitor, der er delt op i mere end 5.000 serier, behandles, som om dine metrikker blev gemt i under to uger.

En sum eller en optælling regnes kun som lav på et fuldstændigt datapunkt med endnu et fuldstændigt efter sig, fordi de nyeste stadig fyldes op. Et vindue på ét minut kan derfor kun finde en, der er høj.

En metrik-monitor, der er oprettet i Opret monitor, starter med én regel på sin første forespørgsel: **Gennemsnittet** over **Seneste 5 minutter**, **Over** den **Værdi**, du angiver, og **Opret en advarsel**.

En ny metrik-monitor, der er oprettet via API'et eller Terraform, har kun de kriterier, du giver den. Uden kriterier bliver den aldrig vurderet og forbliver i den status, den startede i. Disse to på dens første forespørgsel er en begyndelse, begge med aggregeringen **Vilkårlig værdi**:

| Kriterium | Betingelse | Effekt |
| --- | --- | --- |
| Tjek, om … er offline | **Lig med** `0` | Sætter monitoren offline og erklærer en hændelse, der løses automatisk |
| Tjek, om … er online | **Større end** `0` | Sætter monitoren online |

> [!NOTE]
> Offline-kriteriet udløses af en rapporteret værdi på 0, ikke af stilhed. For at få en advarsel, når en metrik holder op med at komme, sætter du dens **Hvis ingen data** til **Trigger**.

## Gennemgået eksempel: en voksende kø

Du vil have en hændelse, når checkout-køen forbliver dyb. Forespørgsel `a` er gaugen `checkout.queue.depth` med **Aggreger efter** Max, og **Tidsvindue** er **Seneste 5 minutter**. Én evaluering ser disse fem datapunkter på ét minut hver:

| Minut | 10:01 | 10:02 | 10:03 | 10:04 | 10:05 |
| --- | --- | --- | --- | --- | --- |
| `a` | 640 | 980 | 1.500 | 1.620 | 1.100 |

En regel **Over** `1000` giver et forskelligt svar for hvert valg under **Målt som**:

| Målt som | Sammenlignet med 1.000 | Matcher? |
| --- | --- | --- |
| Gennemsnittet | 1.168 | Ja |
| Summen | 5.840 | Ja |
| Den højeste værdi | 1.620 | Ja |
| Den laveste værdi | 640 | Nej |
| Hver værdi (hele vinduet) | 640, 980, 1.500, 1.620, 1.100 | Nej: to punkter er ikke over 1.000 |
| En vilkårlig værdi (på et vilkårligt tidspunkt) | 640, 980, 1.500, 1.620, 1.100 | Ja: 1.500 er |

**Gennemsnittet** advarer om et vedvarende efterslæb og ignorerer et enkelt dybt minut; **Hver værdi (hele vinduet)** venter, til hvert minut i intervallet er dybt; **En vilkårlig værdi (på et vilkårligt tidspunkt)** advarer ved det første dybe minut.

## Advarsler pr. serie (Group By)

**Gruppér efter** på en metrikforespørgsel deler forespørgslen op i én serie pr. unik attributværdi (én pr. vært, én pr. container, én pr. monteringspunkt), og en monitor med Group By evaluerer hver serie uafhængigt. Den ene indstilling er forskellen mellem "flåden er usund" og "`prod-db-01` er usund".

### Én advarsel pr. gruppe

Med Group By sat til `host.name` giver en monitor for diskforbrug, der holder øje med halvtreds værter, **én advarsel (eller hændelse) pr. vært over tærsklen**. Når vært A fyldes op, åbner den sin egen advarsel; når vært B fyldes op ti minutter senere, åbner den en anden, separat advarsel ved siden af.

Uden Group By er den samme monitor én skalar: forespørgslen samler alle værter i ét tal, og monitoren giver **én advarsel for hele monitoren**. Mens den advarsel er åben, giver en anden vært over tærsklen intet (monitoren advarer allerede, så der er intet nyt at give), og vagthavende ingeniør hører aldrig om vært B. **Group By er måden at få advarsler pr. vært på.** Vil du kaldes pr. vært, pr. container eller pr. monteringspunkt, så angiv det.

### Uafhængig løsning

Hver advarsel pr. gruppe følger sin egen gruppe. Når vært A falder under tærsklen igen, løses dens advarsel af sig selv, og advarslen for vært B forbliver åben, indtil vært B kommer sig. Når én gruppe kommer sig, lukker det aldrig en anden gruppes advarsel.

En gruppe, der intet sender, har ikke rettet sig. Når dens labels nævner en vært, en klynge, en database eller en anden ressource på OneUptimes lister, og der intet høres fra den ressource, mens andre rapporterer, forbliver dens advarsel åben, og monitoren beholder den status, den har fået fra gruppen. Evalueringen i monitorens logfiler nævner ressourcen og siger, siden hvornår den har været tavs. Advarslen løses, når ressourcen rapporterer igen og er i orden, når den arkiveres, eller når den har været tavs i 24 timer. En gruppe, der ophører, mens dens ressource stadig rapporterer, som en slettet pod eller en afmonteret disk, løses af sig selv. Med **Hvis ingen data** sat til **Treat As Zero** tæller en tavs gruppe som 0, så dens advarsel løses, medmindre også 0 opfylder kriteriet.

En monitor, der er grupperet efter vært, klynge eller en anden ressource på listerne, opdager også en, der holder op med at sende, når dens kriterium siger, hvad manglende data betyder. Den forventer højst, at 10.000 ressourcer rapporterer, de første efter navn. Er der flere, kan en af de andre blive tavs uden en advarsel, og evalueringen siger det.

### Mange grupper på én gang

Et tjek åbner et kriteriums advarsel for højst 50 grupper og dets hændelse for højst 50. Når flere grupper kommer over tærsklen på én gang, som når en node går ned med alle sine pods, får de første 50 deres egen, og der åbnes én advarsel (eller hændelse) mere for resten: titlen siger, hvor mange grupper den står for, og beskrivelsen nævner dem. Mens den er åben, åbner de grupper intet af deres eget, og den løses, så snart ingen af dem er over tærsklen længere. En gruppe, der kommer over tærsklen senere, får sin egen, som enhver gruppe.

### Hver serie på oversigten

Monitorens **Oversigt** viser i **Serier** hver serie, det seneste tjek læste: seriens labels, som dens advarsler navngiver dem, dens seneste værdi, de kriterier, den opfylder, og dens åbne hændelse eller advarsel. En serie, der holder monitorens status, viser **Holder status**. En monitor med mange serier viser 50 af dem, dem, der holder status eller opfylder et kriterium, først, og siger, hvor mange der er.

### Hvad hver advarsel gemmer

Hver advarsel eller hændelse, der åbnes for én gruppe, gemmer kun den kontrol, der åbnede den, for netop den gruppe: dens serie, dens punkter og evalueringsoversigten. Ingen gemt kontrol er større end 256 KB, og logfilerne for en kontrol, der måtte beskæres for at passe, siger det.

Advarsler og hændelser, der blev åbnet før dette, gemte alle evalueringens grupper, op til flere titals megabyte hver, på posten og igen på hver af dens tilstandsændringer. Efter opgraderingen beskærer et job, der kører hver time, dem lidt ad gangen og beholder hver posts egen gruppe, indtil der ikke er flere tilbage.

> [!NOTE]
> På en selvhostet installation genbruger PostgreSQL den plads, de beskårne kontroller efterlader, men giver den ikke tilbage til disken. For at gøre databasen mindre, når de er beskåret, skal du køre `VACUUM FULL` på de største tabeller i et vedligeholdelsesvindue, da den låser hver tabel, mens den skriver den om, eller bruge `pg_repack`, som ikke gør det.

### Evalueringen af kriterier er anderledes

- **Grupperede monitorer evaluerer alle kriterier.** Alvorlighedsniveauer kan derfor udløses for forskellige grupper på samme tid: med "Critical: større end 95" over "Warning: større end 80" åbner en vært på 96 % en kritisk advarsel, mens en vært på 85 % åbner en almindelig advarsel i samme tjek. En vært, der overskrider begge niveauer, får stadig præcis én advarsel, fra det første kriterium, der matcher, så **sorter kriterierne med det alvorligste først**. Niveauer er kriterier på samme metrik, der kun adskiller sig ved deres tærskler. Kriterier på forskellige metrikker åbner hver deres egen advarsel: en vært, der overskrider både sin CPU-tærskel og sin hukommelsestærskel i samme tjek, får to advarsler.
- **Ugrupperede monitorer stopper ved det første kriterium, der matcher.** Kun det ene kriterium udløses, endnu en grund til at sætte advarselskriteriet over det sunde: et bredt sundt kriterium øverst matcher i næsten hvert tjek og forhindrer, at advarselskriteriet under det nogensinde evalueres.
- **En grupperet monitors status kommer tilbage med de serier, der ændrede den.** Monitoren har én status, der sættes af det første kriterium, der matcher, blandt dem, der ændrer status: et kriterium, der kun advarer, sætter ingen. Et kriterium, der kun bringer den tilbage til dens **Standardstatus for monitor** og ikke åbner nogen advarsel eller hændelse, venter på de serier, der opfyldte et kriterium, som satte en anden status, og matcher, når hver af dem opfylder det: en vært, der aldrig var tæt på tærsklen, bringer ikke monitoren tilbage. Indtil da beholder monitoren sin status, selv når intet kriterium, der ændrer status, matcher, så et sundt kriterium lidt under tærsklen forhindrer, at en serie, der svinger omkring den, får status til at skifte. Hver series advarsel løses stadig for sig.

| Vært | Disk brugt | Critical (> 95) | Warning (> 80) | Givet advarsel |
| --- | --- | --- | --- | --- |
| `prod-db-01` | 96 % | Ja | Ja | Critical |
| `prod-db-02` | 85 % | Nej | Ja | Warning |
| `prod-db-03` | 40 % | Nej | Nej | Ingen |

### Vælg en attribut at gruppere efter

Gruppér efter en attribut, der virkelig identificerer en særskilt ting, du ville kalde nogen ud for: værtsattributten for en værtsmetrik på tværs af flåden, container- eller pod-attributten for en containermetrik, monteringspunkt- eller enhedsattributten for en filsystem- eller disk-I/O-metrik, interface-attributten for en netværksmetrik. Rullelisten **Gruppér efter** udfyldes med de attributter, din collector faktisk sender, så vælg fra listen i stedet for at skrive en nøgle i hånden.

Gruppér ikke en metrik, der allerede er én skalar for hele systemet (et leder-flag for hele klyngen, et efterslæb i scheduleren eller CPU'en på én vært i en monitor for én vært). At gruppere sådanne metrikker giver præcis én serie og ændrer intet ud over advarslernes titler.

Grupperingsattributtens værdier er også tilgængelige som [skabelonvariabler](/docs/monitor/incident-alert-templating) i titlen, beskrivelsen og afhjælpningsnoterne for advarslen eller hændelsen: gruppering efter `host.name` lader titlen lyde `Disk almost full on {{host.name}}`.

## Advar om et PromQL-udtryk

Et trin kan holde øje med et PromQL-udtryk i stedet for metrikforespørgsler: Prometheus' forespørgselssprog, over dit projekts metrikker, som på siden [PromQL](/docs/telemetry/promql). Hver serie, udtrykket returnerer, bedømmes for sig, ligesom en grupperet forespørgsels: den åbner sin egen advarsel eller hændelse, som løses, når serien kommer sig eller ikke længere returneres.

:::steps
### Skift til PromQL

I **Metrik at holde øje med** klikker du på **PromQL**. **Forespørgselsbygger** fører tilbage til metrikforespørgslerne.

### Skriv udtrykket

Skriv det, for eksempel `sum by (job) (rate(http_requests_total{status=~"5.."}[5m]))`, eller start fra **Tilføj et metriknavn**. Diagrammet under det tegner hver serie over tidsvinduet og siger, hvad der er galt med et udtryk, der ikke kører, og [hvorfor et udtryk ikke finder noget](/docs/telemetry/promql#når-en-forespørgsel-ikke-finder-noget).

### Fastlæg reglen

I **Hvornår der advares** vælger du under **Målt som**, hvordan hver serie måles, og derefter et **Tidsvindue**, en **Betingelse** og en **Værdi**, som for metrikforespørgsler. Udtrykket evalueres hvert minut i vinduet, så **Hver værdi (hele vinduet)** over **Seneste 5 minutter** kræver, at en serie overskrider i fem minutter, som `for: 5m` gør i en advarselsregel i Prometheus. Et vindue på mere end en time evalueres i stedet 30 til 60 gange med lige store mellemrum, et døgns hvert 24. minut: det, der sker mellem to af dem, ses ikke.
:::

- **En sammenligning i udtrykket** beholder kun de serier, den gælder for: `rate(errors_total[5m]) > 0.1` returnerer serierne over 0.1 og ingen andre. Klik på **Flyt til Hvornår der advares** for at gøre den til reglens sammenligning, så diagrammet viser hver serie, og reglen bedømmer hver enkelt. Så længe sammenligningen står i udtrykket, kræver **Hver værdi (hele vinduet)**, at den gælder hvert minut, der evalueres. Et minut, hvor den ikke gør, selv om dataene er der, starter ventetiden forfra og løser advarslen, som i Prometheus, og monitorens log nævner det minut. Et minut uden data gør ingen af delene.
- **Hver serie bedømmes ved hver kontrol.** Én kontrol gemmer op til 60.000 datapunkter, for eksempel dem fra 1.000 serier over en time eller fra 12.000 over 5 minutter. Når udtrykket returnerer flere, gemmer den først serierne med en åben advarsel eller hændelse, derefter dem, der opfylder et kriterium. Kun når de alene er for mange, udelades nogle af dem: intet åbnes eller løses for dem ved den kontrol, og monitorens log siger, hvor mange de er. Aggreger så udtrykket med `sum by (...)`, tilføj label-matchere, eller gør tidsvinduet kortere.
- **Grænserne for enhver PromQL-forespørgsel gælder**, over metrikkerne for de tjenester, monitoren nævner, eller for hele projektet, når den ikke nævner nogen.
- **Dens diagrammer tegner udtrykket.** Kortet øverst på monitorens side **Oversigt** tegner hver serie, udtrykket returnerer, og en hændelse eller advarsel, den åbner, tegner den ene serie, der åbnede den, med kriteriets værdi som en linje og den side, der advarer, skraveret. De læser udtrykket, som du må læse det, med de samme grænser som siden [PromQL](/docs/telemetry/promql).
- **Dens statusændringer linker til seriens logs og traces.** **Vis årsag** på monitorens **Statustidslinje** og notifikationen om ændringen slutter med links til logs og traces for den serie, der satte status. Linkene filtrerer efter de attributter, seriens labels kom fra, sådan som logs og spans gemmer dem: `resource_host_name` er `resource.host.name`, og `job` er navnet på dens tjeneste. En label, der ikke kommer fra netop én attribut, udelades: en, som udtrykket selv har lavet, for eksempel med `label_replace`, en, som kun metrikker har, såsom `le` og `quantile`, og en, som to attributter med forskellige navne har lavet. Hvert link siger, hvad det filtrerer efter, og hvad det udelader.
- **Anomalibetingelserne tilbydes ikke**: et udtryk har ingen egen historik at sammenligne med. Det gør prognosebetingelserne.

## Fejlfinding

:::details Diagrammet viser en overskridelse, men monitoren advarede ikke
Tjek først **Målt som**: **Hver værdi (hele vinduet)** matcher kun, når hvert datapunkt i tidsintervallet overskrider værdien, og **Gennemsnittet** udglatter en kort spids. **Hver værdi (hele vinduet)** venter også, til en serie har data for hele tidsintervallet, så en vært eller deployment, der lige er begyndt at sende data, bliver ikke bedømt endnu. Tjek derefter, at reglen læser den forespørgsel eller formel, du mener (`a` er ikke formlen `c`), og at **Værdi** er i den enhed, du tror.
:::

:::details Metrikken holdt op med at komme, og intet skete
Et tidsinterval uden datapunkter er ikke en værdi på 0. Med **Hvis der ikke er data** på standardværdien, **Intet**, matcher reglen ikke. Sæt det til **Advar, som om den matchede** under **Flere felter** i **Hvornår der advares** for at få en advarsel om stilhed.
:::

:::details Jeg får én advarsel for hele flåden
Forespørgslen har ingen **Gruppér efter**, så alle værter samles i ét tal. Gruppér forespørgslen efter vært-, container- eller monteringspunktattributten (se [Advarsler pr. serie](#advarsler-pr-serie-group-by)).
:::

:::details Et anomalikriterium udløses aldrig
Det er stadig ved at lære: den time på ugen, det sammenligner med, har endnu ikke to ugers historik. En forespørgsel, der er filtreret eller grupperet efter en attribut, lærer af sin egen serie, så en ny vært eller pod skal lære, uanset hvor længe metrikken har rapporteret. En percentil af et histogram, medmindre den er af en `_bucket`-metrik fra Prometheus, bliver ved med at lære for altid, og det gør en sum, en optælling eller en forespørgsel på et histogram, der er filtreret eller grupperet efter en attribut, også, hvis dine metrikker gemmes i under to uger: der er ingen historik at sammenligne dem med.
:::

## Næste skridt

:::cards
- [Hændelse- og advarselsskabeloner](/docs/monitor/incident-alert-templating): Sæt værten og værdien ind i advarslernes titler.
- [Log-monitor](/docs/monitor/logs-monitor): Få advarsler om logmængde og -indhold, pr. gruppe.
- [Værts-monitor](/docs/monitor/host-monitor): Færdige tjek af CPU, hukommelse og disk for dine værter.
- [OpenTelemetry](/docs/telemetry/open-telemetry): Send metrikker til OneUptime.
:::
