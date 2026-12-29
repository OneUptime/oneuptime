# Dashboard-widgets

En widget er én flise på et dashboard. Denne side gennemgår hver widget i kataloget **Tilføj widget**, hvad den viser, og de indstillinger, der betyder noget, i katalogets egne grupper. For at placere widgets i gitteret og gemme dem, se [Opret et dashboard](/docs/dashboards/authoring).

:::cards
- [Hvilken widget skal jeg bruge?](#hvilken-widget-skal-jeg-bruge): Vælg ud fra det spørgsmål, flisen besvarer.
- [Diagrammer og tal](#diagrammer-og-tal): Diagram, Værdi, Måler og Tabel, ud fra en metrikforespørgsel.
- [Logs, traces og sikkerhed](#logs-traces-og-sikkerhed): Volumendiagrammer, live-strømme og lister.
- [Sortering af lister og tabeller](#sortering-af-lister-og-tabeller): Sortér efter en kolonne, og vælg den rækkefølge, alle ser.
- [Når en widget ikke kan vises](#når-en-widget-ikke-kan-vises): Hvad en ødelagt widget viser, og hvordan du retter den.
:::

## Hvilken widget skal jeg bruge?

Start med det spørgsmål, flisen skal besvare:

| Spørgsmålet | Widgetten |
| --- | --- |
| Hvordan har en metrik ændret sig over tid? | **Diagram** |
| Hvor mange logs, af hvilken alvorlighed, over tid? | **Logdiagram** |
| Hvor hurtige er anmodningerne, og hvor mange fejler, over tid? | **Spordiagram** |
| Hvad er ét bestemt tal lige nu? | **Værdi**, eller **Måler** når det har et kendt interval |
| Hvilke værter, tjenester eller endpoints skiller sig ud? | **Tabel** eller **Sportabel** |
| Hvad sker der lige nu? | **Logstrøm**, **Sporliste**, **Hændelsesliste** eller **Advarselsliste** |
| Er alle vores sites oppe? | **Monitorliste** |
| Holder vi den pålidelighed, vi har lovet? | **SLO** eller **SLO-liste** |
| Kommer folk igennem et forløb, og kommer de tilbage? | **Tragt** eller **Fastholdelse af brugere** |
| Hvilken tilstand er vores klynger og værter i? | En widget fra gruppen Infrastruktur |
| Hvor i verden er vores netværk, og hvad er nede? | **Netværkskort** |
| Hvad koster vores skyer, og hvilket team bruger pengene? | **Cloudomkostning** |
| En overskrift, en note, klokken på et andet kontor? | **Tekst** eller **Ur** |
| Data, der ligger uden for OneUptime? | En widget fra gruppen Eksterne datakilder |
| Noget, ingen widget dækker? | **HTML**, når du er sikker på, at ingen anden widget gør det |

```mermaid title="Vælg en widget, ét spørgsmål ad gangen"
flowchart TB
    q1("Ændrer svaret<br/>sig over tid?") -->|"Ja"| w1["Diagram, Log Chart<br/>eller Trace Chart"]
    q1 -->|"Nej"| q2("Er det ét tal?")
    q2 -->|"Nej"| q3("Er det ting og<br/>deres tilstand?")
    q2 -->|"Ja"| w2["Værdi, eller en Måler<br/>ved et kendt interval"]
    q3 -->|"Ja"| w3["En listewidget<br/>eller en tabel"]
    q3 -->|"Nej"| w4["Tekst, Ur<br/>eller HTML"]
```

De fleste dashboards blander nogle få: et diagram øverst, en værdi eller to ved siden af, en tekstoverskrift og en liste eller to nedenunder.

## Diagrammer og tal

Disse fire widgets læser en metrikforespørgsel, bygget som metrikudforskeren bygger en: vælg en metrik og en aggregering, tilføj attributfiltre, og gruppér efter en attribut for at få én serie pr. værdi.

### Diagram

En tidsserie med en eller flere metrikforespørgsler over dashboardets tidsinterval. **Diagramtype** tegner den som et linje-, søjle-, areal-, stablet areal- eller cirkeldiagram. **Tilføj forespørgsel** tilføjer endnu en metrikforespørgsel, og **Tilføj formel** en formel, der kombinerer dem med `+`, `-`, `*`, `/`, `%`, `^` og parenteser, som i `(1 - a) * 100`. Hver forespørgsels **Visningsindstillinger** tilføjer en forklaring og en enhed, en farve, advarsels- og kritiske linjer og en rate pr. sekund for tællere, der kun vokser.

Hver forespørgsel tegner sit eget diagram, under hinanden i widgetten. Vil du i stedet tegne en forespørgsel i diagrammet for forespørgslen før den, som flere linjer på de samme akser, så slå **Læg oven på forrige forespørgsel** til i dens **Visningsindstillinger**: for eksempel `mem_used` og `mem_total` i ét diagram. Alle forespørgsler efter den første har kontakten, og hver forespørgsel, der har den slået til, kommer med i samme diagram, så tre eller flere forespørgsler kan dele ét. Slå den fra for at give forespørgslen sit eget diagram igen.

Et overlejret diagram tager sin titel, sin diagramtype og sin venstre værdiakse fra sin første forespørgsel, så en forespørgsel i det aflæses i den forespørgsels enhed, hvor det kan lade sig gøre. En forespørgsel i en anden enhed af samme slags tegnes i diagrammets enhed, som megabyte i et diagram i gigabyte eller sekunder i et diagram i millisekunder. En forespørgsel i en enhed af en anden slags, som bytes i et diagram i procent, tegnes mod en ekstra værdiakse i diagrammets højre side, i sin egen enhed, og kontakten siger det. Forklaringen under diagrammet nævner hver akses enhed og den akse, hver serie tegnes mod. Kun en tredje slags enhed passer til ingen af akserne: den tegnes på sin egen skala, uden akse, og både diagrammet og kontakten siger det. Aflæs dens værdier i forklaringen og værktøjstippet, eller giv sådan en forespørgsel sit eget diagram for at aflæse den mod en akse.

Brug den, når linjens form fortæller historien: latenstid, fejl, gennemløb eller køens længde.

### Værdi

Ét stort tal med en sparkline: forespørgslens værdi over hele tidsintervallet, lagt sammen for en sum eller en optælling, den højeste for et maksimum, den laveste for et minimum og ellers gennemsnittet. En pil sammenligner anden halvdel af intervallet med første, hver halvdel beregnet på samme måde, farvet efter **Trendretning**: om en højere værdi er bedre eller dårligere, eller udledt af metrikkens navn. Peg på pilen for at se begge halvdeles værdier, og på sparklinen for at aflæse et punkts værdi og tidspunkt. **Advarselstærskel** gør baggrunden gul og **Kritisk tærskel** rød, når værdien når dem. I forespørgslens **Visningsindstillinger** gør **Omregn til rate pr. sekund** værdien til en rate, f.eks. anmodninger pr. sekund for en optælling af anmodninger, og **Enhed** angiver den enhed, den skrives i.

Brug den, når ét tal besvarer spørgsmålet: fejlraten, P95-latenstiden eller antal anmodninger håndteret i dag.

### Måler

En skive mellem et minimum og et maksimum, 0 og 100 medmindre du angiver dem, med en gul zone fra **Advarselstærskel** og en rød zone fra **Kritisk tærskel**.

Brug den, når værdien lever i et kendt interval: CPU- eller diskforbrug i procent, eller en køs kapacitet.

### Tabel

Metrikværdier som rækker. **Gruppér efter attributter** giver én række pr. værdi, for eksempel én pr. `host.name`; uden den er hver række et tidsrum. **Metrikker og kolonner** angiver kolonnerne: metrikker og formler over dem, som tilgængelighed i procent. Når du grupperer, gør **Saml over tid** hver rækkes serie til én værdi: den seneste værdi, gennemsnittet, summen, minimum eller maksimum.

Slå **Farv efter tærskler** til i en kolonne for at farve dens værdier: En værdi, der når **Advarselstærskel**, bliver ravgul med en trekant, og en, der når **Kritisk tærskel**, bliver rød og fed med en cirkel. En procentkolonne starter ved 80 og 90. For en kolonne, hvor lave værdier er problemet, som ledig diskplads, skal du vælge **Lavere er værre** under **Retning**.

Tærskler læser det tal, tabellen viser, så en udnyttelsesmetrik, der sendes som en brøkdel af 1, som `system.cpu.utilization`, vises og sammenlignes som en procentdel. Under **Tærskelfarver** udfylder **Farvet baggrund** hele cellen i stedet for at farve tallet.

Brug den til en opdeling i stedet for en tendens: de mest støjende værter, fejl pr. tjeneste, anmodninger pr. endpoint.

### Værditilknytninger

Et tal kan sige, hvad det betyder. Angiv under **Værditilknytninger**, i indstillingerne for en værdi eller en tabels kolonne, hvordan nogle af værdierne vises: `DOWN` i rødt ved 101, grønt fra 0 til 80 eller `UNKNOWN` i gråt, når der ikke kommer noget ind. Hver tilknytning gælder én af tre:

- **Værdi**: ét tal eller én tekst, f.eks. 101 eller `failed`.
- **Interval**: alle tal fra det ene til det andet, begge medregnet. Lad en ende stå tom, hvis der ikke er en grænse i den side.
- **Ingen data**: der er slet ingen værdi.

Giv den en tekst, en farve eller begge dele. Med en farve alene bliver tallet stående, i den farve. En tekst træder i tallets sted, medmindre du slår **Vis værdien ved siden af teksten** til. Ligesom tærskler læser tilknytninger det tal, widgetten viser, og en tilknytnings farve går forud for en tærskels.

Passer to til den samme værdi, gælder den første på listen; træk dem i den rækkefølge, du vil have. Med intervaller fra 0 til 80 og fra 80 til 95 ligger en måling på 80 i det første.

### Følg en monitor

Et tal kan se fint ud, mens det, det måler, er nede. Vælg en monitor under **Monitorstatus**, i indstillingerne for en værdi eller et diagram, og widgetten siger det, så længe monitoren ikke er i drift. En værdi viser monitorens status, f.eks. »Offline«, i statussens farve med tallet ved siden af. Et diagram viser status ved siden af sin titel og beholder sine linjer. Når monitoren er i drift igen, skifter widgetten selv tilbage ved næste opdatering.

Den, der ikke må se monitoren, ser widgetten uden status.

## Tekst, ur og HTML

Disse widgets har ikke brug for nogen datakilde.

### Tekst

En linje eller en tekstblok, til en overskrift, en note eller links til dine runbooks. Slå **Markdown** til for at tegne overskrifter, links, lister, kode og tabeller; ellers vises teksten, som den er skrevet, med fed, kursiv eller understregning, hvis du vil.

### Ur

Det aktuelle klokkeslæt i en hvilken som helst tidszone, som cifre eller som en analog urskive, med en etiket som "Kontoret i Sydney". Uden tidszone viser det hver seers egen. Tilføj et pr. kontor for at se, hvem der er vågen.

### HTML

Din egen HTML, CSS og JavaScript, tegnet som en widget. Dens indstillinger er HTML-brødteksten, et valgfrit stylesheet, et valgfrit script og tre tilladelseskontakter.

Brug den, når du har brug for noget, ingen indbygget widget dækker: et indlejret badge fra en tredjepart, en tabel hentet fra et internt API, en tilpasset forklaring eller et sæt stylede links til dine egne værktøjer.

#### Hvad den kan og ikke kan

Widgetten gengives i en sandboxet ramme på sin egen isolerede oprindelse. Inde i den ramme kan din kode mere eller mindre hvad som helst: bygge DOM, køre timere, hente fra enhver URL, tegne på et canvas.

Det, den ikke kan, er at nå OneUptime-siden omkring den. Den har ingen adgang til dashboardets DOM, cookies, lokale lager eller API-session, og den kan ikke få browserfanen til at navigere væk. Det gælder, uanset om dashboardet er privat eller delt offentligt.

To konsekvenser, der er værd at kende, før du indsætter noget:

- Et `fetch` fra widgetten er en anmodning på tværs af oprindelser fra en uigennemsigtig oprindelse, så den server, du kalder, skal tillade den med CORS. Det understøttes ikke at kalde OneUptime API herfra.
- Widgetten starter gennemsigtig. Angiv en baggrund på `body` i din CSS, hvis du vil have den til at fylde kortet. I det mørke tema starter dens tekst lys, og dens element `<html>` har klassen `dark`: start en CSS-regel med `html.dark` for kun at style det mørke tema.

#### Brug af dashboard-variabler

Skriv `{{variableName}}` hvor som helst i HTML, CSS eller JavaScript, så erstattes det med variablens aktuelle værdi, før widgetten gengives. Når der vælges en ny værdi, gengives widgetten igen. En pladsholder, der nævner en variabel, som ikke findes, bliver stående, som den er.

Scripts får de samme værdier, plus dashboardets tidsinterval, på `window.ONEUPTIME`:

```javascript title="window.ONEUPTIME"
window.ONEUPTIME.variables.environment; // current value, or "" if unset
window.ONEUPTIME.startDate; // ISO 8601 string, start of the dashboard's time range
window.ONEUPTIME.endDate; // ISO 8601 string, end of it
```

Widgetten genindlæses, hver gang dashboardet opdateres, så en widget, der henter sine egne data, følger med opdateringsintervallet.

#### Tilladelser

**Kør JavaScript** (slået til som standard) kører dit script. Slå den fra for kun at gengive markup og typografier: scriptet udelades så helt fra widgetten i stedet for blot at blive blokeret.

**Åbn links i en ny fane** (slået til som standard) lader links og `window.open` åbne en browserfane. Links åbner altid i en ny fane; widgetten kan aldrig få selve dashboardet til at navigere.

**Tillad indsendelse af formularer** (slået fra som standard) lader en `<form>` inde i widgetten blive sendt.

Den, der kan redigere dashboardet, bestemmer, hvad denne widget kører, og alle, der ser dashboardet, kører det: på et offentligt dashboard gælder det også anonyme besøgende. Behandl redigeringsadgang til et dashboard med en HTML-widget, som du ville behandle adgang til enhver anden kode, du udgiver.

## Logs, traces og sikkerhed

| Widget | Hvad den viser | Indstillinger, der betyder noget |
| --- | --- | --- |
| **Logdiagram** | Logvolumen over tid, én serie pr. alvorlighed, som søjler, linjer eller arealer. | Alvorligheder, tekst som brødteksten indeholder, attributfiltre. |
| **Logstrøm** | De seneste loglinjer, der matcher et filter. | Alvorlighed, tekst som brødteksten indeholder, attributfiltre som `@service.name:checkout`, hvor mange rækker. |
| **Spordiagram** | Antal anmodninger, antal fejl eller svartid (gennemsnit, minimum, maksimum, P50 til P99) over tid. | Metrikken, hvilke spans der tælles, og en attribut at dele serierne op efter. |
| **Sporliste** | De seneste traces med deres varighed og status. | Status, hvor mange rækker. |
| **Sportabel** | De største span-navne, statusser eller attributværdier efter antal anmodninger, med median-, gennemsnits-, minimums- og maksimumssvartider. | Hvad rækkerne grupperes efter, og hvilke spans der tælles. |
| **Sikkerhedshændelser** | De seneste sikkerhedshændelser med alvorlighed, hændelsesklasse og vært. | Alvorligheder, hændelsesklasser, tekst som meddelelsen indeholder. |
| **Flow af sikkerhedshændelser** | Et flow af sikkerhedshændelser fra deres kilde, gennem deres hændelsesklasse, til deres alvorlighed. | Alvorligheder, hvor mange hændelser. |

Trace-widgets tæller kun rod-spans, som trace-udforskeren gør, medmindre du medtager underordnede spans i deres indstillinger. Et almindeligt mønster er et latenstidsdiagram øverst med en liste over langsomme traces nedenunder.

## Hændelser, advarsler og monitorer

| Widget | Hvad den viser | Filtre |
| --- | --- | --- |
| **Hændelsesliste** | Hændelser med deres tilstand og alvorlighed. | Uløste, bekræftede eller løste; alvorlighed, tilstand, monitorer og etiketter. |
| **Advarselsliste** | Advarsler med deres tilstand og alvorlighed. | Uløste, bekræftede eller løste; alvorlighed, tilstand, monitorer og etiketter. |
| **Monitorliste** | Monitorer med deres aktuelle status. | I drift eller ej, status, monitortype og etiketter, eller en **Etiketvariabel**, som seerne vælger i værktøjslinjen. |

Som de fleste listewidgets kan disse tre tegne en honeycomb af celler farvet efter status i stedet for en tabel: vælg det under **Visningstilstand**. De viser den aktuelle tilstand, uanset dashboardets tidsinterval.

## Serviceniveaumål

### SLO

Ét serviceniveaumål (SLO), tegnet enten som ét tal eller som en linje over tid.

**Indstillinger**: hvilket SLO, eller det SLO, der er valgt i en dashboard-variabel; hvilket af dets tre tal (SLI, Error Budget Remaining eller Burn Rate); visning som Tile eller Diagram; og en valgfri titel.

- **Felt** viser det aktuelle tal, plus en anden linje, hvor der er en: målet under SLI, de resterende minutter under fejlbudgettet. En statusmærkat farver det hele.
- **Diagram** tegner det samme tal over dashboardets tidsinterval, med målet markeret som en stiplet linje på SLI-serien. Historikken skrives med få minutters mellemrum af evalueringsworkeren, så et helt nyt SLO vises som et tomt diagram, indtil det er blevet evalueret første gang.

Brug den, når dashboardet besvarer "holder vi det, vi har lovet?" snarere end "hvad sker der lige nu?".

SLO-widgetten virker på [offentlige dashboards](/docs/dashboards/sharing). Det, der offentliggøres, er SLO'ets nøgletal (navn, mål, aktuel SLI, resterende fejlbudget, burn rate og status), uanset hvilket af dem widgetten tegner. Definitionen forbliver privat: de monitorer, det holder øje med, dets etiketter, beskrivelse, forespørgsel og evalueringsplan sendes aldrig til en offentlig seer. En Tile-widget offentliggør kun disse aktuelle tal; en Diagram-widget offentliggør også historikken for den ene serie, den tegner, og intet andet.

### SLO List

Hvert SLO med dets status, SLI, fejlbudget og burn rate, med det mindste resterende budget først. Filtrér den efter status eller etiketter, eller med en **Etiketvariabel**, som seerne vælger i værktøjslinjen. [SLO-metrikker og -dashboards](/docs/slo/metrics) viser begge SLO-widgets i brug.

## Produktanalyse

| Widget | Hvad den viser |
| --- | --- |
| **Tragt** | En tragt gemt på en RUM-applikations side **Tragte**: af de personer, der udførte dens første trin i dashboardets tidsinterval, hvor mange der gik videre til hvert næste trin. |
| **Fastholdelse af brugere** | En fastholdelsestabel gemt på dens side **Fastholdelse af brugere**: personer grupperet efter, hvornår de første gang udførte dens startbegivenhed, og den andel af hver gruppe, der kom tilbage i hver periode efter, med **Alle kohorter** over dem. |

Gem tragten eller fastholdelsestabellen på dens side først (se [Gemte tragte og fastholdelsestabeller](/docs/rum/product-analytics#gemte-tragte-og-fastholdelsestabeller)), og vælg den derefter i widgettens indstillinger. Widgetten bruger dens navn som titel, medmindre du giver den en, og læser den igen ved hver opdatering, så en ændring, der gemmes på siden, vises på dashboardet. **Åbn i Tragte** eller **Åbn i Fastholdelse af brugere** åbner den på dens side i dashboardets tidsinterval. At se den kræver det samme som at se siden. Et offentligt dashboard viser kun dens titel: dens tal tæller din applikations slutbrugere. Er widgetten for smal til alle tabellens perioder, viser den de første, der er plads til, og skriver under tabellen, hvor mange flere der er; den linje åbner også tabellen på dens side.

## Infrastruktur

Hver af disse widgets viser de ressourcer, en agent eller en collector rapporterer til OneUptime. Indsnævr dem efter klynge, vært eller navnerum i deres filtre, og vis dem som en liste eller som en honeycomb.

| Gruppe | Widgets | Udfyldes af |
| --- | --- | --- |
| **Værter** | **Værter**, med deres forbindelsesstatus, OS, CPU og hukommelse | Collectoren på hver vært: se [Hvad der tæller som en vært](/docs/telemetry/hosts#hvad-der-tæller-som-en-vært) |
| **Kubernetes** | **Pods**, **Noder**, **Navnerum**, **Udrulninger**, **StatefulSets**, **DaemonSets**, **Job**, **CronJobs** | [Kubernetes-agent](/docs/monitor/kubernetes-agent) |
| **Docker** | **Værter**, **Containere**, **Billeder**, **Netværk**, **Diskenheder** | Docker-agenten |
| **Docker Swarm** | **Noder**, **Tjenester** | Docker Swarm-agenten |
| **Podman** | **Værter**, **Containere**, **Billeder**, **Netværk**, **Diskenheder** | Podman-agenten |
| **Proxmox** | **Noder**, **Gæster** | Proxmox-agenten |
| **VMware** | **Værter**, **Virtuelle maskiner** | VMware-agenten, eller et vCenter, du forbinder |
| **XCP-ng** | **Værter**, **VM'er** | XCP-ng-agenten |
| **Ceph** | **OSD'er**, som en væg farvet efter tilstand, og **Pools** | Ceph-agenten |
| **Lagerarrays** | **Diskenheder**, og **Hardware** som en væg farvet efter status | Lagerarray-agenten |
| **Cloudomkostninger** | **Cloudomkostning**, en total, en opdeling eller en tendens for forbruget | De omkostninger, dine [cloudkonti](/docs/telemetry/cloud-accounts) rapporterer |

Brug dem til én side, der blander tilstanden af din infrastruktur med telemetrien fra de arbejdsbelastninger, der kører på den. Widgetten Cloudomkostning er ikke en liste: se [Cloudomkostninger](#cloudomkostninger).

### Network Map

Dine netværkssites tegnet på verdenskortet, hvert fastgjort på sin egen breddegrad og længdegrad og farvet efter, hvordan det står til med det. Sites tæt på hinanden deler en markør med antallet skrevet indeni. Peg på en markør for at læse, hvordan det står til med hvert af dens sites, det værste først. Klik på den for at åbne dens site eller, når den står for flere, for at vælge et på listen over dem. På et offentligt dashboard siger en markør det samme og åbner ingen side.

En markør er rød, når et site i den er offline, ravgul, når intet er offline, men et er forringet, grøn, når alle sites i den, der har en status, er i drift, og grå, når intet af dem har en status endnu. Et site uden status ændrer aldrig en markørs farve: peg på markøren for at læse, hvor mange af dens sites der endnu ikke har en. Signaturforklaringen under kortet nævner farverne, og (i) i slutningen af den siger, hvornår en markør får hver af dem.

Kortet indrammer sig selv om de sites, det har tegnet: et netværk inden for ét land fylder rammen med det land, og ét spredt over flere kontinenter åbner på hele verden. Tæt nok på tegner det også grænserne mellem delstater og provinser. Der er ingen knapper til at zoome eller panorere: en dashboardflise er et billede, og siden Network Map under Network er der, hvor du zoomer ind og går hierarkiet igennem.

Over kortet står, hvor mange sites der er offline, og hvor mange der er forringede, for en rød prik på to pixels blandt to hundrede grønne er ikke noget, nogen læser på dashboardafstand. Under det fortæller en dækningslinje, hvad kortet ikke viser: sites uden koordinater, og om rækkegrænsen blev nået.

**Indstillinger**: titel, kort- eller listevisning, højeste antal tegnede sites, om sitenavne skal skrives, og filtre efter sitetype og efter status. Sitenavne forsvinder automatisk, når kortet bliver for fyldt til, at de kan læses; værktøjstippet navngiver stadig hver markør.

Et site vises kun, hvis det har koordinater. Tilføj breddegrad og længdegrad på sitet (eller importér dem fra en CSV) for at fastgøre det.

## Cloudomkostninger

### Cloudomkostning

Hvad dine skyer koster, ved siden af de tjenester, der bruger pengene, for dashboardets tidsinterval. Den læser de samme tal som **Cloud → Forbrug → Omkostninger** og en omkostningsgruppes side, for de samme dage.

- **Dækker**: alle konti, én **Konto**, en **Omkostningsgruppe** eller en **Omkostningsvisning**. Vælg kontoen, gruppen eller visningen i indstillingen under den.
- **Vis**: en total i forhold til perioden før, en opdeling af de største dele eller en tendens for hver dags forbrug.
- **Opdel efter**: tjenester, regioner, konti eller ressourcer. En omkostningsvisnings opdeling viser dens grupper og det, ingen gruppe tager.
- **Omkostningsgrundlag**: faktureret, amortiseret eller netto. Tomt er det projektets, som Omkostninger åbner med.

Tallene er i den valuta, Omkostninger viser dem i: den, de fleste af dine konti faktureres i, eller amerikanske dollars, hvor deres clouds omregner nok af dem. At se den kræver det samme som at se Omkostninger: hver læser ser det, de må læse. Et offentligt dashboard viser kun titlen. Se [Cloudomkostninger og besparelser](/docs/telemetry/cloud-costs#rapporter-og-eksporter) for rapporter og eksporter af de samme tal.

## Eksterne datakilder

Gruppen Eksterne datakilder tegner et **Diagram**, en **Værdi**, en **Måler** eller en **Tabel** ud fra et system, som OneUptime ikke ejer: Prometheus, PostgreSQL, MySQL, SQL Server, ClickHouse, Loki, Elasticsearch eller et hvilket som helst REST API. Du forbinder systemet én gang og skriver derefter hver widgets forespørgsel i systemets eget sprog. [Eksterne datakilder](/docs/dashboards/data-sources) viser hvordan. En værdi og en tabel kan også have [værditilknytninger](#værditilknytninger), og en værdi og et diagram kan [følge en monitor](#følg-en-monitor).

## Sortering af lister og tabeller

Klik på overskriften på en kolonne for at sortere en liste eller en tabel efter den: et første klik sorterer, som tabellen nedenfor siger, det næste klik den anden vej, og det efterfølgende sætter widgetten tilbage i sin egen rækkefølge. På den kolonne, widgetten allerede er sorteret efter, vender et klik rækkefølgen om. En pil markerer den kolonne, rækkerne er sorteret efter.

| Kolonne | Første klik | Næste klik |
| --- | --- | --- |
| En status, en tilstand eller en alvorlighed | Værste først | Bedste først |
| Et tidspunkt | Nyeste først | Ældste først |
| Et tal | Højeste først | Laveste først |
| Tekst | A til Å | Å til A |

Værst følger dit projekts egen rækkefølge: en monitorstatus efter dens prioritet, en hændelses eller en advarsels alvorlighed og tilstand efter den rækkefølge, du har dem i, og en ressource, der er nede, ikke klar eller slukket, før en sund. En pods fase sorteres Failed, så Unknown, så Pending, så Running og Succeeded. En SLO's SLI og fejlbudget samt en Proxmox-gæsts VMID sorteres med de laveste først.

Hele listen sorteres, ikke kun rækkerne på skærmen: en liste, der viser 25 rækker, sorteret med de værste først, viser de 25 værste af dem alle. Rækker, der står lige, beholder widgettens egen rækkefølge. En kolonne, en liste ikke kan sorteres efter som helhed, som en sikkerhedshændelses besked, sorterer ikke.

### Din egen sortering

Din sortering er kun din: din browser husker den for den widget på det dashboard, så en genindlæsning eller en vægskærms genstart beholder den, og ingen andre ser den. Det klik, der sætter widgetten tilbage i sin egen rækkefølge, glemmer din sortering, og widgetten følger derefter sin egen rækkefølge, også når en redaktør ændrer den senere.

### Den rækkefølge, alle ser

For at vælge den rækkefølge, en widget åbner i for alle, redigerer du den og vælger rækkefølgen under **Sortér**, eller du klikker på en kolonneoverskrift i dens **Live Preview**, og klikker så på **Gem ændringer**. Du ser den nye rækkefølge med det samme; en seer, der har sorteret widgetten på sin egen måde, beholder sin sortering.

Dashboardskabelonerne åbner deres lister over værter, noder, pods, Swarm-tjenester og netværksenheder med de værste først.

Gennem API'et og Terraform er rækkefølgen widgettens `arguments.sort`: en kolonne og en retning, for eksempel `status:desc`. En listewidget afviser en kolonne, den ikke har, og fejlen opremser de sorteringer, den har.

## På et offentligt dashboard

Et [offentligt dashboard](/docs/dashboards/sharing) tegner de fleste widgets for sine besøgende, og hver viser kun det, den er sat op til at vise. Nogle få kan ikke vises uden en indlogget session:

- **Logdiagram**, **Spordiagram**, **Sportabel**, **Sikkerhedshændelser**, **Flow af sikkerhedshændelser**, **Tragt**, **Fastholdelse af brugere** og **Cloudomkostning** skriver på deres plads, at de ikke er tilgængelige på offentlige dashboards.
- Widgets fra Eksterne datakilder viser deres data, når de læser **Dette projekts metrikker (PromQL)**, aldrig deres forespørgsler. En widget med en ekstern datakilde udelades helt fra et offentligt dashboard.
- En widget, der [følger en monitor](#følg-en-monitor), viser besøgende navnet på og farven af status, så længe monitoren ikke er i drift, og ellers intet om monitoren.
- En kolonne, der er skjult i en tabel fra gruppen Eksterne datakilder, sendes aldrig til besøgende, heller ikke når tabellen er sorteret efter den.

## Når en widget ikke kan vises

En widget, der ikke kan tegnes, viser **Denne widget kunne ikke vises** på sin egen plads, og resten af dashboardet bliver ved med at virke. Det sker, når OneUptime ikke har nogen widget af dens type (en, der er fjernet, stavet forkert, da dashboardet blev skrevet via API'et, eller tilføjet af en nyere version), eller når widgetten fejler, mens den tegnes, for eksempel fordi dens gemte indstillinger er ufuldstændige.

Hvis du kan redigere dashboardet, så klik på **Rediger widget** på den. Dashboardet skifter til redigeringstilstand med widgettens indstillinger åbne: ret dem, eller klik på **Slet widget**, og derefter på **Gem ændringer**. En widget, der fejlede, mens den blev tegnet, tilbyder også **Prøv igen**, og tegnes igen ved næste automatiske opdatering, eller når du ændrer tidsintervallet.

Besøgende på et offentligt dashboard får kun at vide, at widgetten ikke kunne vises.

## Næste trin

:::cards
- [Dashboard-variabler & filtre](/docs/dashboards/variables): Lad seerne rette widgets mod en tjeneste, en vært eller en kunde.
- [Eksterne datakilder](/docs/dashboards/data-sources): Vis Prometheus, SQL, Loki og mere ved siden af dine egne data.
- [Opret et dashboard](/docs/dashboards/authoring): Tilføj, arrangér og gem widgets.
- [Deling & offentlige dashboards](/docs/dashboards/sharing): Del dashboardet uden for dit team.
:::
