# Dashbord-widgets

En widget er én flis på et dashbord. Denne siden går gjennom hver widget i katalogen **Legg til widget**, hva den viser og innstillingene som betyr noe, i katalogens egne grupper. For å plassere widgets i rutenettet og lagre dem, se [Opprette et dashbord](/docs/dashboards/authoring).

:::cards
- [Hvilken widget bør jeg bruke?](#hvilken-widget-bør-jeg-bruke): Velg ut fra spørsmålet flisen svarer på.
- [Diagrammer og tall](#diagrammer-og-tall): Diagram, Verdi, Måler og Tabell, fra en målingsspørring.
- [Logger, spor og sikkerhet](#logger-spor-og-sikkerhet): Volumdiagrammer, sanntidsstrømmer og lister.
- [Sortere lister og tabeller](#sortere-lister-og-tabeller): Sorter etter en kolonne, og velg rekkefølgen alle ser.
- [Når en widget ikke kan vises](#når-en-widget-ikke-kan-vises): Hva en ødelagt widget viser, og hvordan du fikser den.
:::

## Hvilken widget bør jeg bruke?

Start med spørsmålet flisen skal svare på:

| Spørsmålet | Widgeten |
| --- | --- |
| Hvordan har en måling endret seg over tid? | **Diagram** |
| Hvor mange logger, av hvilken alvorlighet, over tid? | **Loggdiagram** |
| Hvor raske er forespørslene, og hvor mange feiler, over tid? | **Spordiagram** |
| Hva er ett bestemt tall akkurat nå? | **Verdi**, eller **Måler** når det har et kjent område |
| Hvilke verter, tjenester eller endepunkter skiller seg ut? | **Tabell** eller **Sportabell** |
| Hva skjer akkurat nå? | **Loggstrøm**, **Sporliste**, **Hendelsesliste** eller **Varselliste** |
| Er alle nettstedene våre oppe? | **Monitorliste** |
| Holder vi påliteligheten vi har lovet? | **SLO** eller **SLO-liste** |
| Kommer folk gjennom en flyt, og kommer de tilbake? | **Trakt** eller **Brukerlojalitet** |
| Hvilken tilstand er klyngene og vertene våre i? | En widget fra gruppen Infrastruktur |
| Hvor i verden er nettverket vårt, og hva er nede? | **Nettverkskart** |
| Hva koster skyene våre, og hvilket team bruker pengene? | **Skykostnad** |
| En overskrift, et notat, klokka på et annet kontor? | **Tekst** eller **Klokke** |
| Data som ligger utenfor OneUptime? | En widget fra gruppen Eksterne datakilder |
| Noe ingen widget dekker? | **HTML**, når du er sikker på at ingen annen widget gjør det |

```mermaid title="Velg en widget, ett spørsmål om gangen"
flowchart TB
    q1("Endrer svaret<br/>seg over tid?") -->|"Ja"| w1["Diagram, Log Chart<br/>eller Trace Chart"]
    q1 -->|"Nei"| q2("Er det ett tall?")
    q2 -->|"Nei"| q3("Er det ting og<br/>tilstanden deres?")
    q2 -->|"Ja"| w2["Verdi, eller en Måler<br/>ved et kjent område"]
    q3 -->|"Ja"| w3["En listewidget<br/>eller en tabell"]
    q3 -->|"Nei"| w4["Tekst, Klokke<br/>eller HTML"]
```

De fleste dashbord blander noen få: et diagram øverst, en verdi eller to ved siden av, en tekstoverskrift og en liste eller to under.

## Diagrammer og tall

Disse fire widgetene leser en målingsspørring, bygget slik målingsutforskeren bygger en: velg en måling og en aggregering, legg til attributtfiltre, og grupper etter et attributt for å få én serie per verdi.

### Diagram

En tidsserie med én eller flere målingsspørringer over dashbordets tidsintervall. **Diagramtype** tegner den som et linje-, stolpe-, areal-, stablet areal- eller kakediagram. **Legg til spørring** legger til enda en målingsspørring, og **Legg til formel** en formel som kombinerer dem med `+`, `-`, `*`, `/`, `%`, `^` og parenteser, som i `(1 - a) * 100`. Hver spørrings **Visningsinnstillinger** legger til en forklaring og en enhet, en farge, varsel- og kritiske linjer og en rate per sekund for tellere som bare vokser.

Hver spørring tegner sitt eget diagram, under hverandre i widgeten. For å tegne en spørring i diagrammet til spørringen før den i stedet, som flere linjer på de samme aksene, slår du på **Legg over forrige spørring** i dens **Visningsinnstillinger**: for eksempel `mem_used` og `mem_total` i ett diagram. Alle spørringer etter den første har bryteren, og hver spørring som har den på, kommer i samme diagram, så tre eller flere spørringer kan dele ett. Slå den av for å gi spørringen sitt eget diagram igjen.

Et overlagt diagram tar tittelen, diagramtypen og den venstre verdiaksen fra sin første spørring, så en spørring i det leses i den spørringens enhet der det går an. En spørring i en annen enhet av samme slag tegnes i diagrammets enhet, som megabyte i et diagram i gigabyte, eller sekunder i et diagram i millisekunder. En spørring i en enhet av et annet slag, som byte i et diagram i prosent, tegnes mot en ekstra verdiakse på høyre side av diagrammet, i sin egen enhet, og bryteren sier det. Forklaringen under diagrammet nevner hver akses enhet og aksen hver serie tegnes mot. Bare et tredje slag enhet passer på ingen av aksene: den tegnes på sin egen skala, uten akse, og både diagrammet og bryteren sier det. Les verdiene i forklaringen og verktøytipset, eller gi en slik spørring sitt eget diagram for å lese den mot en akse.

Bruk den når formen på linjen forteller historien: ventetid, feil, gjennomstrømning eller kødybde.

### Verdi

Ett stort tall med en sparkline: spørringens verdi over hele tidsintervallet, summert for en sum eller en telling, den høyeste for et maksimum, den laveste for et minimum og ellers gjennomsnittet. En pil sammenligner den andre halvdelen av intervallet med den første, hver halvdel regnet ut på samme måte, farget etter **Trendretning**: om en høyere verdi er bedre eller verre, eller lest ut fra målingens navn. Pek på pilen for å se verdien for hver halvdel, og på sparklinen for å lese verdien og tidspunktet for et punkt. **Varselsterskel** gjør bakgrunnen gul og **Kritisk terskel** rød når verdien når dem. I spørringens **Visningsinnstillinger** gjør **Gjør om til rate per sekund** verdien til en rate, for eksempel forespørsler per sekund for en telling av forespørsler, og **Enhet** angir enheten den skrives i.

Bruk den når ett tall svarer på spørsmålet: feilraten, P95-ventetiden eller antall forespørsler betjent i dag.

### Måler

En skive mellom et minimum og et maksimum, 0 og 100 med mindre du angir dem, med en gul sone fra **Varselsterskel** og en rød sone fra **Kritisk terskel**.

Bruk den når verdien lever i et kjent område: CPU- eller diskbruk i prosent, eller kapasiteten til en kø.

### Tabell

Målingsverdier som rader. **Grupper etter attributter** gir én rad per verdi, for eksempel én per `host.name`; uten den er hver rad en tidsbolk. **Målinger og kolonner** angir kolonnene: målinger og formler over dem, som tilgjengelighet i prosent. Når du grupperer, gjør **Slå sammen over tid** hver rads serie om til én verdi: den siste verdien, gjennomsnittet, summen, minimum eller maksimum.

Slå på **Farg etter terskler** i en kolonne for å farge verdiene: En verdi som når **Advarselsterskel**, blir ravgul med en trekant, og en som når **Kritisk terskel**, blir rød og fet med en sirkel. En prosentkolonne starter på 80 og 90. For en kolonne der lave verdier er problemet, som ledig diskplass, velger du **Lavere er verre** under **Retning**.

Terskler leser tallet tabellen viser, så en utnyttelsesmåling som sendes som en brøkdel av 1, som `system.cpu.utilization`, vises og sammenlignes som prosent. Under **Terskelfarger** fyller **Farget bakgrunn** hele cellen i stedet for å farge tallet.

Bruk den til en oppdeling i stedet for en trend: de mest støyende vertene, feilene per tjeneste, forespørslene per endepunkt.

### Verditilordninger

Et tall kan si hva det betyr. Angi under **Verditilordninger**, i innstillingene for en verdi eller for kolonnen i en tabell, hvordan noen av verdiene vises: `DOWN` i rødt ved 101, grønt fra 0 til 80 eller `UNKNOWN` i grått når det ikke kommer inn noe. Hver tilordning gjelder én av tre:

- **Verdi**: ett tall eller én tekst, for eksempel 101 eller `failed`.
- **Intervall**: alle tall fra det ene til det andre, begge medregnet. La en ende stå tom hvis det ikke er noen grense på den siden.
- **Ingen data**: det finnes ingen verdi i det hele tatt.

Gi den en tekst, en farge eller begge deler. Med bare en farge blir tallet stående, i den fargen. En tekst tar tallets plass, med mindre du slår på **Vis verdien ved siden av teksten**. Som terskler leser tilordninger tallet widgeten viser, og fargen til en tilordning går foran fargen til en terskel.

Passer to til samme verdi, gjelder den første i listen; dra dem i den rekkefølgen du vil ha. Med intervaller fra 0 til 80 og fra 80 til 95 ligger en måling på 80 i det første.

### Følg en monitor

Et tall kan se fint ut mens det som måles, er nede. Velg en monitor under **Monitorstatus**, i innstillingene for en verdi eller et diagram, så sier widgeten fra så lenge monitoren ikke er i drift. En verdi viser statusen til monitoren, for eksempel «Offline», i statusens farge, med tallet ved siden av. Et diagram viser statusen ved siden av tittelen og beholder linjene sine. Når monitoren er i drift igjen, går widgeten tilbake av seg selv ved neste oppdatering.

Den som ikke kan se monitoren, ser widgeten uten statusen.

## Tekst, klokke og HTML

Disse widgetene trenger ingen datakilde.

### Tekst

En linje eller en tekstblokk, for en overskrift, et notat eller lenker til runbookene dine. Slå på **Markdown** for å tegne overskrifter, lenker, lister, kode og tabeller; ellers vises teksten slik den er skrevet, med fet, kursiv eller understreking om du vil.

### Klokke

Klokkeslettet nå i en hvilken som helst tidssone, som sifre eller som en analog urskive, med en etikett som "Sydney-kontoret". Uten tidssone viser den hver seers egen. Legg til én per kontor for å se hvem som er våken.

### HTML

Din egen HTML, CSS og JavaScript, tegnet som en widget. Innstillingene er HTML-innholdet, et valgfritt stilark, et valgfritt skript og tre tillatelsesbrytere.

Bruk den når du trenger noe ingen innebygd widget dekker: et innebygd merke fra en tredjepart, en tabell hentet fra et internt API, en tilpasset forklaring eller et sett stiliserte lenker til dine egne verktøy.

#### Hva den kan og ikke kan gjøre

Widgeten gjengis i en sandkasseramme på sin egen isolerte opprinnelse. Inne i den rammen kan koden din gjøre mer eller mindre hva som helst: bygge DOM, kjøre tidtakere, hente fra en hvilken som helst URL, tegne på et canvas.

Det den ikke kan, er å nå OneUptime-siden rundt seg. Den har ingen tilgang til dashbordets DOM, informasjonskapsler, lokale lagring eller API-økt, og den kan ikke få nettleserfanen til å navigere bort. Det gjelder enten dashbordet er privat eller delt offentlig.

To konsekvenser som er verdt å kjenne til før du limer inn noe:

- En `fetch` fra widgeten er en forespørsel på tvers av opprinnelser fra en ugjennomsiktig opprinnelse, så serveren du kaller, må tillate den med CORS. Det støttes ikke å kalle OneUptime-API-et herfra.
- Widgeten starter gjennomsiktig. Angi en bakgrunn på `body` i CSS-en din hvis du vil at den skal fylle kortet. I det mørke temaet starter teksten lys, og elementet `<html>` har klassen `dark`: start en CSS-regel med `html.dark` for å style bare det mørke temaet.

#### Bruke dashbordvariabler

Skriv `{{variableName}}` hvor som helst i HTML, CSS eller JavaScript, så erstattes det med variabelens nåværende verdi før widgeten gjengis. Å velge en ny verdi gjengir widgeten på nytt. En plassholder som nevner en variabel som ikke finnes, blir stående som den er.

Skript får de samme verdiene, pluss dashbordets tidsintervall, på `window.ONEUPTIME`:

```javascript title="window.ONEUPTIME"
window.ONEUPTIME.variables.environment; // current value, or "" if unset
window.ONEUPTIME.startDate; // ISO 8601 string, start of the dashboard's time range
window.ONEUPTIME.endDate; // ISO 8601 string, end of it
```

Widgeten lastes inn på nytt hver gang dashbordet oppdateres, så en widget som henter sine egne data, holder tritt med oppdateringsintervallet.

#### Tillatelser

**Kjør JavaScript** (på som standard) kjører skriptet ditt. Slå den av for bare å gjengi markering og stiler: skriptet utelates da helt fra widgeten i stedet for bare å bli blokkert.

**Åpne lenker i en ny fane** (på som standard) lar lenker og `window.open` åpne en nettleserfane. Lenker åpnes alltid i en ny fane; widgeten kan aldri få selve dashbordet til å navigere.

**Tillat innsending av skjemaer** (av som standard) lar et `<form>` inne i widgeten sendes.

Den som kan redigere dashbordet, bestemmer hva denne widgeten kjører, og alle som ser dashbordet, kjører det: på et offentlig dashbord gjelder det også anonyme besøkende. Behandle redigeringstilgang til et dashbord med en HTML-widget slik du ville behandlet tilgang til all annen kode du leverer.

## Logger, spor og sikkerhet

| Widget | Hva den viser | Innstillinger som betyr noe |
| --- | --- | --- |
| **Loggdiagram** | Loggvolum over tid, én serie per alvorlighet, som stolper, linjer eller arealer. | Alvorligheter, tekst innholdet inneholder, attributtfiltre. |
| **Loggstrøm** | De nyeste logglinjene som samsvarer med et filter. | Alvorlighet, tekst innholdet inneholder, attributtfiltre som `@service.name:checkout`, hvor mange rader. |
| **Spordiagram** | Antall forespørsler, antall feil eller responstid (gjennomsnitt, minimum, maksimum, P50 til P99) over tid. | Målingen, hvilke spenn som telles, og et attributt seriene deles opp etter. |
| **Sporliste** | De nyeste sporene, med varighet og status. | Status, hvor mange rader. |
| **Sportabell** | De største spennavnene, statusene eller attributtverdiene etter antall forespørsler, med median, gjennomsnittlig, minste og største responstid. | Hva radene grupperes etter, og hvilke spenn som telles. |
| **Sikkerhetshendelser** | De nyeste sikkerhetshendelsene, med alvorlighet, hendelsesklasse og vert. | Alvorligheter, hendelsesklasser, tekst meldingen inneholder. |
| **Flyt av sikkerhetshendelser** | En flyt av sikkerhetshendelser fra kilden, gjennom hendelsesklassen, til alvorligheten. | Alvorligheter, hvor mange hendelser. |

Sporwidgetene teller bare rotspenn, slik sporutforskeren gjør, med mindre du tar med underordnede spenn i innstillingene deres. Et vanlig mønster er et ventetidsdiagram øverst med en liste over trege spor under.

## Hendelser, varsler og monitorer

| Widget | Hva den viser | Filtre |
| --- | --- | --- |
| **Hendelsesliste** | Hendelser med tilstand og alvorlighet. | Uløste, bekreftede eller løste; alvorlighet, tilstand, monitorer og etiketter. |
| **Varselliste** | Varsler med tilstand og alvorlighet. | Uløste, bekreftede eller løste; alvorlighet, tilstand, monitorer og etiketter. |
| **Monitorliste** | Monitorer med nåværende status. | I drift eller ikke, status, monitortype og etiketter, eller en **Etikettvariabel** som seerne velger i verktøylinjen. |

Som de fleste listewidgets kan disse tre tegne en bikube av celler farget etter status i stedet for en tabell: velg det under **Visningsmodus**. De viser den nåværende tilstanden, uansett dashbordets tidsintervall.

## Tjenestenivåmål

### SLO

Ett tjenestenivåmål (SLO), tegnet enten som ett tall eller som en linje over tid.

**Innstillinger**: hvilket SLO, eller SLO-et som er valgt i en dashbordvariabel; hvilket av de tre tallene (SLI, Error Budget Remaining eller Burn Rate); visning som Tile eller Diagram; og en valgfri tittel.

- **Flis** viser det nåværende tallet, pluss en andre linje der det finnes en: målet under SLI-et, gjenstående minutter under feilbudsjettet. En statusetikett farger det hele.
- **Diagram** tegner det samme tallet over dashbordets tidsintervall, med målet markert som en stiplet linje på SLI-serien. Historikken skrives med noen minutters mellomrom av evalueringsworkeren, så et helt nytt SLO vises som et tomt diagram til det er evaluert første gang.

Bruk den når dashbordet svarer på "holder vi det vi har lovet?" heller enn "hva skjer akkurat nå?".

SLO-widgeten fungerer på [offentlige dashbord](/docs/dashboards/sharing). Det som publiseres, er SLO-ets nøkkeltall (navn, mål, nåværende SLI, gjenstående feilbudsjett, burn rate og status), uansett hvilket av dem widgeten tegner. Definisjonen forblir privat: monitorene det følger med på, etikettene, beskrivelsen, spørringen og evalueringsplanen sendes aldri til en offentlig seer. En Tile-widget publiserer bare disse nåværende tallene; en Diagram-widget publiserer også historikken til den ene serien den tegner, og ingenting annet.

### SLO List

Hvert SLO med status, SLI, feilbudsjett og burn rate, med minst gjenstående budsjett først. Filtrer den etter status eller etiketter, eller med en **Etikettvariabel** som seerne velger i verktøylinjen. [SLO-målinger og -dashbord](/docs/slo/metrics) viser begge SLO-widgetene i bruk.

## Produktanalyse

| Widget | Hva den viser |
| --- | --- |
| **Trakt** | En trakt lagret på siden **Trakter** i en RUM-applikasjon: av personene som utførte det første trinnet i dashbordets tidsintervall, hvor mange som gikk videre til hvert neste trinn. |
| **Brukerlojalitet** | En lojalitetstabell lagret på siden **Brukerlojalitet**: personer gruppert etter når de første gang utførte starthendelsen, og andelen av hver gruppe som kom tilbake i hver periode etter, med **Alle kohorter** over dem. |

Lagre trakten eller lojalitetstabellen på siden dens først (se [Lagrede trakter og lojalitetstabeller](/docs/rum/product-analytics#lagrede-trakter-og-lojalitetstabeller)), og velg den så i widgetens innstillinger. Widgeten bruker navnet som tittel med mindre du gir den en, og leser den på nytt ved hver oppdatering, så en endring som lagres på siden, vises på dashbordet. **Åpne i Trakter** eller **Åpne i Brukerlojalitet** åpner den på siden dens, i dashbordets tidsintervall. Å se den krever det samme som å se siden. Et offentlig dashbord viser bare tittelen: tallene teller applikasjonens sluttbrukere. Er widgeten for smal for alle periodene i tabellen, viser den de første som får plass, og sier under tabellen hvor mange flere det er; også den linjen åpner tabellen på siden dens.

## Infrastruktur

Hver av disse widgetene viser ressursene som en agent eller en collector rapporterer til OneUptime. Snevre dem inn etter klynge, vert eller navnerom i filtrene, og vis dem som en liste eller som en bikube.

| Gruppe | Widgets | Fylles av |
| --- | --- | --- |
| **Verter** | **Verter**, med tilkoblingsstatus, OS, CPU og minne | Innsamleren på hver vert: se [Hva som teller som en vert](/docs/telemetry/hosts#hva-som-teller-som-en-vert) |
| **Kubernetes** | **Pods**, **Noder**, **Navnerom**, **Distribusjoner**, **StatefulSets**, **DaemonSets**, **Jobber**, **CronJobs** | [Kubernetes-agent](/docs/monitor/kubernetes-agent) |
| **Docker** | **Verter**, **Containere**, **Bilder**, **Nettverk**, **Volumer** | Docker-agenten |
| **Docker Swarm** | **Noder**, **Tjenester** | Docker Swarm-agenten |
| **Podman** | **Verter**, **Containere**, **Bilder**, **Nettverk**, **Volumer** | Podman-agenten |
| **Proxmox** | **Noder**, **Gjester** | Proxmox-agenten |
| **VMware** | **Verter**, **Virtuelle maskiner** | VMware-agenten, eller et vCenter du kobler til |
| **XCP-ng** | **Verter**, **VM-er** | XCP-ng-agenten |
| **Ceph** | **OSD-er**, som en vegg farget etter tilstand, og **Pools** | Ceph-agenten |
| **Lagringsarrayer** | **Volumer**, og **Maskinvare** som en vegg farget etter status | Lagringsarray-agenten |
| **Skykostnader** | **Skykostnad**, en sum, en oppdeling eller en trend for forbruket | Kostnadene [skykontoene](/docs/telemetry/cloud-accounts) dine rapporterer |

Bruk dem til én side som blander tilstanden til infrastrukturen din med telemetrien fra arbeidslastene som kjører på den. Widgeten Skykostnad er ingen liste: se [Skykostnader](#skykostnader).

### Network Map

Nettverkslokasjonene dine tegnet på verdenskartet, hver festet på sin egen breddegrad og lengdegrad og farget etter hvordan det står til med den. Lokasjoner nær hverandre deler en markør med antallet skrevet inni. Pek på en markør for å lese hvordan det står til med hver av lokasjonene i den, den verste først. Klikk på den for å åpne lokasjonen eller, når den står for flere, for å velge en fra listen over dem. På et offentlig dashbord sier en markør det samme og åpner ingen side.

En markør er rød når en lokasjon i den er offline, ravgul når ingen er offline, men en er redusert, grønn når alle lokasjonene i den som har en status, er i drift, og grå når ingen av dem har en status ennå. En lokasjon uten status endrer aldri fargen på en markør: pek på markøren for å lese hvor mange av lokasjonene som ikke har en ennå. Tegnforklaringen under kartet nevner fargene, og (i) på slutten av den sier når en markør får hver av dem.

Kartet rammer seg selv inn rundt lokasjonene det tegnet: et nettverk innenfor ett land fyller rammen med det landet, og ett spredt over kontinenter åpnes på hele verden. Nært nok tegner det også grensene mellom delstater og provinser. Det finnes ingen kontroller for å zoome eller panorere: en dashbordflis er et bilde, og siden Network Map under Network er der du zoomer inn og går gjennom hierarkiet.

Over kartet står det hvor mange lokasjoner som er offline, og hvor mange som er redusert, fordi en rød prikk på to piksler blant to hundre grønne ikke er noe noen leser på dashbordavstand. Under det forteller en dekningslinje hva kartet ikke viser: lokasjoner uten koordinater, og om radgrensen ble nådd.

**Innstillinger**: tittel, kart- eller listevisning, høyeste antall tegnede lokasjoner, om lokasjonsnavn skal skrives, og filtre etter lokasjonstype og etter status. Lokasjonsnavn forsvinner automatisk når kartet blir for fullt til at de kan leses; verktøytipset navngir fortsatt hver markør.

En lokasjon vises bare hvis den har koordinater. Legg til breddegrad og lengdegrad på lokasjonen (eller importer dem fra en CSV) for å feste den.

## Skykostnader

### Skykostnad

Hva skyene dine koster, ved siden av tjenestene som bruker pengene, for dashbordets tidsrom. Den leser de samme tallene som **Sky → Forbruk → Kostnader** og siden til en kostnadsgruppe, for de samme dagene.

- **Dekker**: alle kontoer, én **Konto**, en **Kostnadsgruppe** eller en **Kostnadsvisning**. Velg kontoen, gruppen eller visningen i innstillingen under.
- **Vis**: en sum mot perioden før, en oppdeling av de største delene eller en trend for hver dags forbruk.
- **Del opp etter**: tjenester, regioner, kontoer eller ressurser. Oppdelingen av en kostnadsvisning viser gruppene og det ingen gruppe tar.
- **Kostnadsgrunnlag**: fakturert, amortisert eller netto. Tomt er det prosjektets, som Kostnader åpner med.

Tallene er i valutaen Kostnader viser dem i: den de fleste av kontoene dine faktureres i, eller amerikanske dollar der skyene deres regner om nok av dem. Å se den krever det samme som å se Kostnader: hver leser ser det de kan lese. Et offentlig dashbord viser bare tittelen. Se [Skykostnader og besparelser](/docs/telemetry/cloud-costs#rapporter-og-eksporter) for rapporter og eksporter av de samme tallene.

## Eksterne datakilder

Gruppen Eksterne datakilder tegner et **Diagram**, en **Verdi**, en **Måler** eller en **Tabell** fra et system som OneUptime ikke eier: Prometheus, PostgreSQL, MySQL, SQL Server, ClickHouse, Loki, Elasticsearch eller et hvilket som helst REST-API. Du kobler til systemet én gang og skriver deretter hver widgets spørring i systemets eget språk. [Eksterne datakilder](/docs/dashboards/data-sources) viser hvordan. En verdi og en tabell kan også ha [verditilordninger](#verditilordninger), og en verdi og et diagram kan [følge en monitor](#følg-en-monitor).

## Sortere lister og tabeller

Klikk på overskriften til en kolonne for å sortere en liste eller en tabell etter den: et første klikk sorterer slik tabellen nedenfor sier, neste klikk den andre veien, og klikket etter det setter widgeten tilbake i sin egen rekkefølge. På kolonnen widgeten allerede er sortert etter, snur et klikk rekkefølgen. En pil markerer kolonnen radene er sortert etter.

| Kolonne | Første klikk | Neste klikk |
| --- | --- | --- |
| En status, en tilstand eller en alvorlighetsgrad | Verste først | Beste først |
| Et tidspunkt | Nyeste først | Eldste først |
| Et tall | Høyeste først | Laveste først |
| Tekst | A til Å | Å til A |

Verst følger prosjektets egen rekkefølge: en monitorstatus etter prioriteten, alvorlighetsgraden og tilstanden til en hendelse eller et varsel etter rekkefølgen du har dem i, og en ressurs som er nede, ikke klar eller slått av, før en sunn. Fasen til en pod sorteres Failed, så Unknown, så Pending, så Running og Succeeded. SLI-en og feilbudsjettet til et SLO, og VMID-en til en Proxmox-gjest, sorteres med de laveste først.

Hele listen sorteres, ikke bare radene på skjermen: en liste som viser 25 rader, sortert med de verste først, viser de 25 verste av alle. Rader som står likt, beholder widgetens egen rekkefølge. En kolonne en liste ikke kan sorteres etter som helhet, som meldingen til en sikkerhetshendelse, sorterer ikke.

### Din egen sortering

Sorteringen din er bare din: nettleseren din husker den for den widgeten på det dashbordet, så en ny innlasting eller en omstart av en veggskjerm beholder den, og ingen andre ser den. Klikket som setter widgeten tilbake i sin egen rekkefølge, glemmer sorteringen din, og widgeten følger deretter sin egen rekkefølge, også når en redaktør endrer den senere.

### Rekkefølgen alle ser

For å velge rekkefølgen en widget åpnes i for alle, redigerer du den og velger rekkefølgen under **Sorter**, eller klikker på en kolonneoverskrift i **Live Preview** for den, og klikker så på **Lagre endringer**. Du ser den nye rekkefølgen med en gang; en seer som har sortert widgeten på sin egen måte, beholder sorteringen sin.

Dashbordmalene åpner listene over verter, noder, pods, Swarm-tjenester og nettverksenheter med de verste først.

Gjennom API-et og Terraform er rekkefølgen widgetens `arguments.sort`: en kolonne og en retning, for eksempel `status:desc`. En listewidget avviser en kolonne den ikke har, og feilen lister opp sorteringene den har.

## På et offentlig dashbord

Et [offentlig dashbord](/docs/dashboards/sharing) tegner de fleste widgets for de besøkende, og hver viser bare det den er satt opp til å vise. Noen få kan ikke vises uten en pålogget økt:

- **Loggdiagram**, **Spordiagram**, **Sportabell**, **Sikkerhetshendelser**, **Flyt av sikkerhetshendelser**, **Trakt**, **Brukerlojalitet** og **Skykostnad** sier på sin plass at de ikke er tilgjengelige på offentlige dashbord.
- Widgetene fra Eksterne datakilder viser dataene sine når de leser **Målingene i dette prosjektet (PromQL)**, aldri spørringene sine. En widget med en ekstern datakilde utelates helt fra et offentlig dashbord.
- En widget som [følger en monitor](#følg-en-monitor), viser besøkende navnet på og fargen til statusen så lenge monitoren ikke er i drift, og ingenting annet om monitoren.
- En kolonne som er skjult i en tabell fra gruppen Eksterne datakilder, sendes aldri til besøkende, heller ikke når tabellen er sortert etter den.

## Når en widget ikke kan vises

En widget som ikke kan tegnes, viser **Denne widgeten kunne ikke vises** på sin egen plass, og resten av dashbordet fortsetter å fungere. Det skjer når OneUptime ikke har noen widget av den typen (en som er fjernet, feilstavet da dashbordet ble skrevet gjennom API-et, eller lagt til av en nyere versjon), eller når widgeten feiler mens den tegnes, for eksempel fordi de lagrede innstillingene er ufullstendige.

Hvis du kan redigere dashbordet, klikker du på **Rediger widget** på den. Dashbordet bytter til redigeringsmodus med widgetens innstillinger åpne: rett dem, eller klikk på **Slett widget**, og deretter på **Lagre endringer**. En widget som feilet mens den ble tegnet, tilbyr også **Prøv igjen**, og tegnes på nytt ved neste automatiske oppdatering eller når du endrer tidsintervallet.

Besøkende på et offentlig dashbord får bare beskjed om at widgeten ikke kunne vises.

## Neste steg

:::cards
- [Dashbord-variabler & filtre](/docs/dashboards/variables): La seerne rette widgetene mot en tjeneste, en vert eller en kunde.
- [Eksterne datakilder](/docs/dashboards/data-sources): Vis Prometheus, SQL, Loki og mer ved siden av dine egne data.
- [Opprette et dashbord](/docs/dashboards/authoring): Legg til, ordne og lagre widgets.
- [Deling & offentlige dashbord](/docs/dashboards/sharing): Del dashbordet utenfor teamet ditt.
:::
