# Målingsmonitor

En målingsmonitor spør etter målingene applikasjonene og infrastrukturen din sender til OneUptime, kombinerer dem med formler når du trenger et forhold eller en sum, og sammenligner resultatet med kriteriene dine over et glidende tidsintervall. Bruk den for forespørselsrater, feilforhold, kødybder, CPU, minne og disk (enhver numerisk serie), med ett varsel per vert eller per container når du grupperer den.

:::cards
- [Opprett monitoren](#opprett-en-målingsmonitor): Spørringer, formler, et tidsintervall og kriterier.
- [Slik evalueres den](#slik-evalueres-den): Datapunkter, formler og kriterienes aggregering.
- [Gjennomgått eksempel](#gjennomgått-eksempel-en-kø-som-vokser): De samme dataene under hver aggregering.
- [Varsler per serie](#varsler-per-serie-group-by): Ett varsel per vert, container eller monteringspunkt.
:::

## Slik fungerer det

```mermaid title="Fra målingsspørringer til en status, hvert minutt"
flowchart TB
    Src["Applikasjoner og verter"] -->|OpenTelemetry| Store[("Målinger i OneUptime")]
    Store --> Query["Spørringer a, b<br/>ett datapunkt per intervall"]
    Query --> Formula["Formler, som a / b * 100"]
    Formula --> Reduce["Kriteriets aggregering<br/>Gjennomsnitt, Maksimum, Any Value"]
    Reduce --> Check{"Betingelse oppfylt?"}
    Check -->|Ja| Act["Endre status,<br/>varsel eller hendelse"]
```

Hvert minutt kjører OneUptime hver av monitorens målingsspørringer over tidsintervallet. En spørring returnerer ett datapunkt per tidsintervall, og formler kombinerer spørringene intervall for intervall. Hvert kriterium reduserer deretter datapunktene fra spørringen eller formelen det sjekker (til gjennomsnittet, maksimumet eller en test av hvert punkt), og sammenligner resultatet med terskelen sin.

## Før du starter

- Applikasjonene eller infrastrukturen din sender målinger til OneUptime via OpenTelemetry. Se [OpenTelemetry](/docs/telemetry/open-telemetry).
- Kjenn navnet på målingen og attributtene du vil filtrere eller gruppere på. Listene **Måling** og **Grupper etter** tilbyr bare navn og attributter som OneUptime har mottatt.

## Opprett en målingsmonitor

:::steps
### Start en ny monitor

Gå til **Monitorer**, og klikk på **Opprett monitor**. Eller bygg diagrammet du vil følge med på i målingsutforskeren, og klikk på **Opprett monitor fra denne visningen**: den nye monitoren starter med spørringene derfra.

### Velg Metrics

Under **Monitortype** klikker du på **Flere monitortyper** og velger **Målinger** under **Telemetri**, eller du skriver `metrics` i søkefeltet. Skriv inn et **Navn**, og klikk deretter på **Neste**.

### Legg til målingsspørringene

I **Måling å følge med på** velger du en **Måling** og hvordan den aggregeres med **Aggreger etter**. Åpne **Filtre og gruppering** for å filtrere etter attributter eller gruppere med **Grupper etter**. Klikk på **Legg til måling** for en spørring til, eller på **Legg til formel** for å kombinere dem. Diagrammet under spørringene viser de siste timene, med regelens verdi som en rød linje, så du ser verdiene regelen kommer til å sjekke.

### Si når det skal varsles

I **Når det skal varsles** velger du under **Målt som** hvordan målingen måles, og deretter et **Tidsvindu**, en **Betingelse** og en **Verdi**. Når trinnet har mer enn én spørring eller formel, velger du også **Måling** som regelen leser. Setningen under dem gjentar regelen med vanlige ord.

### Velg hva som skjer

I **Hva som skjer** velger du **Opprett et varsel**, **Erklær en hendelse** eller **Begge**, og gir det en tittel og en alvorlighetsgrad. Mens regelen samsvarer, viser monitoren statusen under **Flere felt**; når den slutter å samsvare, går monitoren tilbake til standardstatusen sin, og varselet eller hendelsen løser seg selv.

### Opprett monitoren

Klikk på **Opprett monitor**. Monitoren åpnes på siden **Oversikt**, og den første evalueringen kjøres innen ett minutt. Kortet øverst på siden viser det monitoren sjekker, slik den leser det, over de siste tre timene: verdien til hvert kriterium er en linje over spørringen eller formelen det sammenligner, siden som varsler er skyggelagt, og monitorens statusendringer og hendelsene og varslene den åpner er markert på tidslinjen, så du ser hvor nær målingen er å varsle. Velg et annet tidsrom, dra over et diagram for å zoome inn, eller endre og legg til målinger rett der; en verdi på en sum eller et antall tegnes på tidsrom der punktene er ett minutt lange, slik monitoren teller dem.
:::

## Hva den spør etter

### Målingsspørringer

| Felt | Hva det gjør | Standard |
| --- | --- | --- |
| **Måling** | Målingen det spørres etter. | Påkrevd |
| **Aggreger etter** | Hvordan verdiene i hvert tidsintervall kombineres til ett datapunkt: Gj.snitt, Sum, Min, Max, Antall eller en persentil (P50, P75, P90, P95 eller P99). | Gj.snitt |
| **Filtrer etter attributter** (under **Filtre og gruppering**) | Bare serier der attributtene oppfyller disse vilkårene. | Ingen filter |
| **Grupper etter** (under **Filtre og gruppering**) | Én serie per unike verdi av disse attributtene (se [Varsler per serie](#varsler-per-serie-group-by)). | Én serie |

Hver spørring og formel får en variabel (`a`, `b`, `c` og så videre) i den rekkefølgen du legger dem til. Et kriterium nevner spørringen eller formelen det sammenligner, med denne variabelen, og lagres ikke når monitoren ikke har noen med det navnet. En monitor som ble lagret før OneUptime kontrollerte dette, kan fortsatt ha et slikt kriterium: Det vurderes i stedet etter den første spørringen, og siden til monitoren og loggen over sjekkene sier det til du velger en annen.

### Formler

En formel kombinerer spørringsvariabler med `+`, `-`, `*`, `/`, `%`, `^` og parenteser, intervall for intervall. Du kan skrive variablene med eller uten `$` foran:

- `a / b * 100`: andelen av `b` som `a` utgjør, i prosent
- `a + b`: to målinger lagt sammen
- `a - b`: forskjellen mellom dem

### Glidende tidsvindu

**Tidsvindu** i **Når det skal varsles** bestemmer hvor langt tilbake hver evaluering ser: **Siste 1 minutt**, **Siste 5 minutter**, **Siste 10 minutter**, **Siste 15 minutter**, **Siste 30 minutter**, **Siste 1 time**, **Siste 2 timer**, **Siste 3 timer**, **Siste 6 timer**, **Siste 12 timer**, **Siste 24 timer**, **Siste 2 dager**, **Siste 3 dager**, **Siste 7 dager**, **Siste 14 dager**, **Siste 30 dager**, **Siste 60 dager**, **Siste 90 dager**, **Siste 180 dager** eller **Siste 365 dager**.

Jo lengre vinduet er, desto bredere er hvert tidsintervall, så ett datapunkt står for mer tid:

| Tidsvindu | Ett datapunkt per |
| --- | --- |
| Siste 1 minutt til Siste 3 timer | minutt |
| Siste 6 timer, Siste 12 timer | 5 minutter |
| Siste 24 timer | 15 minutter |
| Siste 2 dager, Siste 3 dager | 30 minutter |
| Siste 7 dager | time |
| Siste 14 dager, Siste 30 dager | dag |
| Siste 60 dager til Siste 180 dager | uke |
| Siste 365 dager | måned |

## Slik evalueres den

- **Hvert minutt.** En målingsmonitor sjekkes ikke av sonder, så den har ikke noe intervall å angi og ingen side **Sonder og intervall**.
- **Først spørringer, så formler.** Hver spørring returnerer ett datapunkt per tidsintervall i tidsintervallet, med sin **Aggreger etter**. Formler regnes ut for hvert intervall fra spørringenes datapunkter. En spørring som teller det som skjedde, summen eller antallet av en teller eller et histogram, teller 0 i et intervall den ikke har noe datapunkt i, når intervallet har vært over i et minutt, så en feilandel er 0% der ingenting feilet. En måler, et gjennomsnitt eller en persentil uten datapunkt er ukjent, og formelen utelater det intervallet.
- **Deretter regelens mål.** Regelen reduserer datapunktene for målingen sin til det den sammenligner med verdien sin, slik **Målt som** sier:

| Målt som | I de egne kriteriene | Betingelsen sjekkes mot… |
| --- | --- | --- |
| Gjennomsnittet | Gjennomsnitt | gjennomsnittet av datapunktene |
| Summen | Sum | summen av datapunktene |
| Den høyeste verdien | Maximum Value | det høyeste datapunktet |
| Den laveste verdien | Minimum Value | det laveste datapunktet |
| Hver verdi (hele vinduet) | All Values | hvert datapunkt: alle må oppfylle betingelsen og dekke hele tidsintervallet |
| En hvilken som helst verdi (når som helst) | Any Value | hvert datapunkt: det holder at ett av dem oppfyller betingelsen |

- **Kriterier fra topp til bunn.** På en monitor uten Group By avgjør det første kriteriet som samsvarer, så legg det mest alvorlige øverst. En gruppert monitor sjekker alle kriterier for hver serie (se [Evalueringen av kriterier er annerledes](#evalueringen-av-kriterier-er-annerledes)).
- **Ingen data er ikke null.** Når spørringen ikke returnerer noen datapunkter i tidsintervallet, gjør regelen det **Hvis det ikke finnes data** sier, under **Flere felt** i **Når det skal varsles**: **Ingenting** (standard: regelen samsvarer ikke), **Tell det som null** eller **Varsle, som om den samsvarte**. Gjennomsnittet og persentilene til et histogram har ingen datapunkter så lenge ingenting måles: en tjeneste uten forespørsler har ingen svartid.
- **En serie som slutter, er ingen data.** Når Prometheus-mottakeren i en collector ikke lenger kan lese en serie, fordi scrapen feilet eller serien er borte, sender den en staleness-markør: et datapunkt uten verdi. Serien slutter der. En markør er aldri en verdi på 0: et intervall som bare inneholder markører, har ikke noe datapunkt, og en markør ved siden av faktiske verdier endrer ingen av dem. Derfor utløser en mislykket scrape aldri en regel som varsler under en terskel, og en regel som varsler om stillhet, utløses så snart tidsintervallet ikke inneholder noe annet enn markører.
- **Hver verdi trenger hele tidsintervallet.** En serie oppfyller først en regel målt som **Hver verdi (hele vinduet)** når datapunktene dens dekker tidsintervallet, fra starten til nå, uten et hull på mer enn ett manglende datapunkt. Data som fortsetter å komme forsinket – CloudWatchs, eller data fra en collector med en klokke som går for sakte – teller så langt de rekker, og varselet eller hendelsen viser hvor forsinket de kommer. En vert, container eller deployment som nettopp har begynt å sende data, eller som har vært stille en stund, venter til den har data for et helt tidsintervall, og evalueringsloggen viser hvor langt den har kommet: `Waiting for 15 minutes of data: 2 of 15 minutes so far`. En serie der varselet eller hendelsen allerede er åpen, bedømmes bare på datapunktene sine, så et kort hull i dataene løser det ikke. Når målingen rapporterer sjeldnere enn tidsintervallet er langt, teller ett enkelt datapunkt for hele intervallet når det er noen minutter gammelt; for å bedømme hvor lenge en verdi varer, bør tidsintervallet være minst to rapporteringsintervaller langt.
- **OneUptimes eget nedetid er ikke stillhet.** Så lenge tidsintervallet inneholder tid da OneUptime selv ikke mottok data (det startet på nytt, ble oppgradert eller tok igjen et etterslep), venter sjekken: statusen endres ikke, og ingen hendelse eller varsel åpnes eller løses, uansett hva **Hvis det ikke finnes data** sier. Se [Når OneUptime ikke mottar data](/docs/monitor/when-oneuptime-is-not-receiving).
- **En kontroll har grenser.** En monitor kan ha opptil 50 spørringer og 50 formler, en spørring opptil 50 filtre på attributter, og et filter kan lete etter en tekst på opptil 2 000 tegn. Spørringene i én kontroll har fire og et halvt minutt til sammen, og det de finner, kan ta opptil 384 MB minne: som regel nok til to spørringer med 100 000 datapunkter hver og en formel av dem. En monitor som overskrider en av disse grensene, vurderes ikke: Den åpner og løser ingenting, og loggene dens sier hvilken grense det er. Varer det i en time, får monitorens eiere beskjed én gang. Filtrer da spørringene, grupper etter færre attributter, eller fordel dem på flere monitorer. På en server du drifter selv, gir `TELEMETRY_MONITOR_EVALUATION_MAX_MEGABYTES_PER_CHECK` i [innstillingene](/docs/self-hosted/settings-reference) en kontroll mer minne.

## Kriterier

Disse monitorene evaluerer alltid **Målingsverdi**: den aggregerte verdien av den konfigurerte målingsspørringen eller formelen. **Når det skal varsles** setter opp ett kriterium ut fra **Målt som**, **Tidsvindu**, **Betingelse** og **Verdi**. Når målingen har en enhet, velger du verdiens enhet ved siden av den. **Betingelse** er **Over**, **På eller over**, **Under**, **På eller under**, **Nøyaktig**, **Alt annet enn**, **Uvanlig høy**, **Uvanlig lav**, **Uvanlig høy eller lav**, **Ventes å stige over** eller **Ventes å falle under**. For flere kriterier, for eksempel alvorlighetsbånd, klikker du på **Rediger som egne kriterier** under **Flere felt** i **Hva som skjer**: hvert kriterium der har en **Måling**, en **Aggregering**, en **Betingelse** og en **Terskel**.

| Betingelse | Samsvarer når verdien er… |
| --- | --- |
| **Større enn** | over terskelen |
| **Større enn eller lik** | lik terskelen eller høyere |
| **Mindre enn** | under terskelen |
| **Mindre enn eller lik** | lik terskelen eller lavere |
| **Lik** | nøyaktig terskelen |
| **Ikke lik** | alt annet enn terskelen |
| **Unormalt høy** | over det forventede området for denne timen i uken |
| **Unormalt lav** | under det området |
| **Avvikende** | utenfor det området, i hvilken som helst retning |
| **Ventes å stige over** | er på vei over terskelen: trenden er over den ved slutten av **Tidshorisont** |
| **Ventes å falle under** | er på vei under terskelen, ved slutten av **Tidshorisont** |
| **Ingen data** | fraværende: spørringen sendte ingenting i vinduet |
| **Har data** | til stede: spørringen sendte noe i vinduet |

Avviksvilkårene har ingen terskel. **Når det skal varsles** viser i stedet **Følsomhet** (Lav, Middels, som er standard, eller Høy), og de egne kriteriene også et **Grunnlinjevindu** (14 dager, som er standard, 28, 60 eller 90), og hvert datapunkt sammenlignes med samme time i uken på tidligere dager, så langt tilbake som det vinduet rekker. Det som skjer nå, er aldri del av sammenligningen, så en endring som varer, fortsetter å varsle til den en uke senere har kommet inn i de tidligere dagene. Inntil den timen i uken har to ukers historikk, lærer kriteriet fortsatt og gir ingen varsler.

Prognosebetingelsene sammenligner hvor målingen er på vei, med terskelen, så en disk som fylles litt hver dag, varsler dager før den er full. Hver sjekk trekker en rett linje gjennom datapunktene til hver serie i **Tidsvindu** og følger den så langt frem som **Tidshorisont** sier, fra 1 time til 30 dager: en uke med mindre du endrer det. Kriteriet treffer når linjen er forbi terskelen ved slutten av den tiden, og hendelsen sier hvor målingen er på vei og når den krysser terskelen. Velg et langt vindu, for eksempel **Siste 7 dager**, så linjen følger hvordan målingen vokser, og ikke de daglige svingningene. En serie får en prognose når dataene dekker halve vinduet, og ikke lenger når dataene slutter å komme. For å bli varslet før et filsystem blir fullt, overvåk `system.filesystem.utilization` med Max, gruppert etter vert og monteringspunkt, og varsle når det ventes å stige over 90 % innen 7 dager.

Hva et datapunkt sammenlignes med, avhenger av spørringen:

- **Tjenestene.** En monitor som navngir tjenester, sammenlignes bare med de tjenestene. En som ikke navngir noen, sammenlignes med alle tjenester som rapporterer målingen.
- **Et gjennomsnitt, minimum, maksimum eller persentil av en vanlig måling** sammenlignes med målingens målinger, så langt tilbake som **Grunnlinjevindu** rekker.
- **En sum eller en telling, og enhver spørring på et histogram,** sammenlignes med spørringens egne datapunkter, og det gjør også en persentil av målingen `_bucket` fra et Prometheus-histogram. Datapunktene beholdes like lenge som målingene dine, så sammenligningen rekker ikke lenger tilbake enn det: 15 dager, med mindre du har endret det.
- **En spørring som er filtrert eller gruppert etter et attributt,** sammenlignes med sine egne datapunkter, hver serie med sine, slik at en vert vurderes etter hva den verten gjør. De går så langt tilbake som målingene dine beholdes. Er det under to uker, sammenlignes et gjennomsnitt, et minimum, et maksimum eller en persentil i stedet med alle seriene i tjenestene sine, noe som bare merker en endring som er stor nok til å gå utenfor området til alle seriene, og en sum, en telling eller en spørring på et histogram fortsetter å lære. En persentil av et histogram fortsetter alltid å lære, med mindre den er av en `_bucket`-måling fra Prometheus. En monitor som er delt inn i mer enn 5 000 serier, behandles som om målingene dine beholdes i under to uker.

En sum eller en telling regnes bare som lav på et fullstendig datapunkt med enda et fullstendig datapunkt etter seg, fordi de nyeste fortsatt fylles. Et vindu på ett minutt kan derfor bare finne en som er høy.

En målingsmonitor som er opprettet i Opprett monitor, starter med én regel på den første spørringen: **Gjennomsnittet** over **Siste 5 minutter**, **Over** **Verdi** du angir, og **Opprett et varsel**.

En ny målingsmonitor som er opprettet via API-et eller Terraform, har bare kriteriene du gir den. Uten kriterier blir den aldri vurdert og blir stående i statusen den startet i. Disse to på den første spørringen er en begynnelse, begge med aggregeringen **Minst én verdi**:

| Kriterium | Betingelse | Virkning |
| --- | --- | --- |
| Sjekk om … er offline | **Lik** `0` | Setter monitoren som offline og erklærer en hendelse som løses automatisk |
| Sjekk om … er tilkoblet | **Større enn** `0` | Setter monitoren som tilkoblet |

> [!NOTE]
> Offline-kriteriet utløses av en rapportert verdi på 0, ikke av stillhet. For å bli varslet når en måling slutter å komme, setter du **Hvis ingen data** for den til **Utløser**.

## Gjennomgått eksempel: en kø som vokser

Du vil ha en hendelse når checkout-køen forblir dyp. Spørring `a` er måleren `checkout.queue.depth`, med **Aggreger etter** Max, og **Tidsvindu** er **Siste 5 minutter**. Én evaluering ser disse fem datapunktene på ett minutt hver:

| Minutt | 10:01 | 10:02 | 10:03 | 10:04 | 10:05 |
| --- | --- | --- | --- | --- | --- |
| `a` | 640 | 980 | 1 500 | 1 620 | 1 100 |

En regel **Over** `1000` gir et ulikt svar for hvert valg under **Målt som**:

| Målt som | Sammenlignet med 1 000 | Samsvarer? |
| --- | --- | --- |
| Gjennomsnittet | 1 168 | Ja |
| Summen | 5 840 | Ja |
| Den høyeste verdien | 1 620 | Ja |
| Den laveste verdien | 640 | Nei |
| Hver verdi (hele vinduet) | 640, 980, 1 500, 1 620, 1 100 | Nei: to punkter er ikke over 1 000 |
| En hvilken som helst verdi (når som helst) | 640, 980, 1 500, 1 620, 1 100 | Ja: 1 500 er det |

**Gjennomsnittet** varsler om et vedvarende etterslep og ignorerer ett enkelt dypt minutt; **Hver verdi (hele vinduet)** venter til hvert minutt i intervallet er dypt; **En hvilken som helst verdi (når som helst)** varsler ved det første dype minuttet.

## Varsler per serie (Group By)

**Grupper etter** på en målingsspørring deler spørringen opp i én serie per unike attributtverdi (én per vert, én per container, én per monteringspunkt), og en monitor med Group By evaluerer hver serie uavhengig. Den ene innstillingen er forskjellen mellom «flåten er usunn» og «`prod-db-01` er usunn».

### Ett varsel per gruppe

Med Group By satt til `host.name` gir en monitor for diskbruk som følger med på femti verter, **ett varsel (eller én hendelse) per vert over terskelen**. Når vert A fylles opp, åpner den sitt eget varsel; når vert B fylles opp ti minutter senere, åpner den et andre, separat varsel ved siden av.

Uten Group By er den samme monitoren én skalar: spørringen slår alle verter sammen til ett tall, og monitoren gir **ett varsel for hele monitoren**. Mens det varselet er åpent, gir en andre vert over terskelen ingenting (monitoren varsler allerede, så det er ikke noe nytt å gi), og vakthavende ingeniør hører aldri om vert B. **Group By er måten å få varsler per vert på.** Vil du bli tilkalt per vert, per container eller per monteringspunkt, angir du det.

### Uavhengig løsning

Hvert varsel per gruppe følger sin egen gruppe. Når vert A faller under terskelen igjen, løses varselet dens av seg selv, og varselet for vert B forblir åpent til vert B kommer seg. At én gruppe kommer seg, lukker aldri en annen gruppes varsel.

En gruppe som ikke sender noe, har ikke kommet seg. Når etikettene nevner en vert, en klynge, en database eller en annen ressurs som OneUptime har på listene sine, og ingenting høres fra den ressursen mens andre rapporterer, forblir varselet åpent, og monitoren beholder statusen den har fått fra gruppen. Evalueringen i monitorens logger nevner ressursen og siden når den har vært taus. Varselet løses når ressursen rapporterer igjen og er i orden, når den arkiveres, eller når den har vært taus i 24 timer. En gruppe som tar slutt mens ressursen fortsatt rapporterer, som en slettet pod eller en avmontert disk, løses av seg selv. Med **Hvis ingen data** satt til **Treat As Zero** teller en taus gruppe som 0, så varselet løses, med mindre også 0 oppfyller kriteriet.

En monitor som er gruppert etter vert, klynge eller en annen ressurs på listene, merker også en som slutter å sende, når kriteriet sier hva manglende data betyr. Den venter data fra høyst 10 000 ressurser, de første etter navn. Er det flere, kan en av de andre bli taus uten et varsel, og evalueringen sier det.

### Mange grupper på én gang

En sjekk åpner et kriteriums varsel for høyst 50 grupper og dets hendelse for høyst 50. Når flere grupper kommer over terskelen samtidig, som når en node går ned med alle podene sine, får de første 50 sitt eget, og ett varsel (eller én hendelse) til åpnes for resten: tittelen sier hvor mange grupper det står for, og beskrivelsen nevner dem. Mens det er åpent, åpner de gruppene ingenting eget, og det løses så snart ingen av dem er over terskelen lenger. En gruppe som kommer over terskelen senere, får sitt eget, som enhver gruppe.

### Hver serie i oversikten

Monitorens **Oversikt** viser i **Serier** hver serie den siste sjekken leste: seriens etiketter, slik varslene dens navngir dem, siste verdi, kriteriene den oppfyller og den åpne hendelsen eller varselet. En serie som holder monitorens status, viser **Holder statusen**. En monitor med mange serier viser 50 av dem, de som holder statusen eller oppfyller et kriterium, først, og sier hvor mange det er.

### Hva hvert varsel lagrer

Hvert varsel eller hver hendelse som åpnes for én gruppe, lagrer sjekken som åpnet den, bare for den gruppen: serien, punktene og sammendraget av evalueringen. Ingen lagret sjekk er større enn 256 KB, og loggene til en sjekk som måtte kortes ned for å få plass, sier det.

Varsler og hendelser som ble åpnet før dette, lagret alle gruppene i evalueringen, opptil flere titalls megabyte hver, på posten og igjen på hver av tilstandsendringene. Etter oppgraderingen korter en jobb som kjører hver time dem ned litt om gangen og beholder hver posts egen gruppe, til det ikke er noen igjen.

> [!NOTE]
> På en selvdriftet installasjon gjenbruker PostgreSQL plassen de nedkortede sjekkene etterlater, men gir den ikke tilbake til disken. For å krympe databasen når de er kortet ned, kjører du `VACUUM FULL` på de største tabellene i et vedlikeholdsvindu, siden den låser hver tabell mens den skriver den på nytt, eller bruker `pg_repack`, som ikke gjør det.

### Evalueringen av kriterier er annerledes

- **Grupperte monitorer evaluerer alle kriterier.** Alvorlighetsnivåer kan derfor utløses for ulike grupper samtidig: med «Critical: større enn 95» over «Warning: større enn 80» åpner en vert på 96 % et kritisk varsel, mens en vert på 85 % åpner et advarselsvarsel i samme sjekk. En vert som overskrider begge nivåene, får fortsatt nøyaktig ett varsel, fra det første kriteriet som samsvarer, så **sorter kriteriene med det mest alvorlige først**. Nivåer er kriterier på samme måling som bare skiller seg i tersklene. Kriterier på ulike målinger åpner hver sitt eget varsel: en vert som går over både CPU-terskelen og minneterskelen sin i samme sjekk, får to varsler.
- **Ugrupperte monitorer stopper ved det første kriteriet som samsvarer.** Bare det ene kriteriet utløses, enda en grunn til å legge varslingskriteriet over det friske: et bredt friskt kriterium øverst samsvarer i nesten hver sjekk og hindrer at varslingskriteriet under det noen gang evalueres.
- **Statusen til en gruppert monitor kommer tilbake med seriene som endret den.** Monitoren har én status, satt av det første kriteriet som samsvarer blant dem som endrer statusen: et kriterium som bare varsler, setter ingen. Et kriterium som bare bringer den tilbake til **Standard monitorstatus** og ikke åpner noe varsel eller noen hendelse, venter på seriene som oppfylte et kriterium som setter en annen status, og samsvarer når hver av dem oppfyller det: en vert som aldri var nær terskelen, bringer ikke monitoren tilbake. Inntil da beholder monitoren statusen sin, også når ingen kriterier som endrer statusen samsvarer, så et friskt kriterium litt under terskelen hindrer at en serie som svinger rundt den, får statusen til å skifte hele tiden. Varselet til hver serie løses fortsatt for seg.

| Vert | Disk brukt | Critical (> 95) | Warning (> 80) | Varsel gitt |
| --- | --- | --- | --- | --- |
| `prod-db-01` | 96 % | Ja | Ja | Critical |
| `prod-db-02` | 85 % | Nei | Ja | Warning |
| `prod-db-03` | 40 % | Nei | Nei | Ingen |

### Velg et attributt å gruppere etter

Grupper etter et attributt som virkelig identifiserer en særskilt ting du ville tilkalt noen for: vertsattributtet for en vertsmåling på tvers av flåten, container- eller pod-attributtet for en containermåling, monteringspunkt- eller enhetsattributtet for en filsystem- eller disk-I/O-måling, grensesnittattributtet for en nettverksmåling. Nedtrekkslisten **Grupper etter** fylles med attributtene collectoren din faktisk sender, så velg fra listen i stedet for å skrive en nøkkel for hånd.

Ikke grupper en måling som allerede er én skalar for hele systemet (et lederflagg for hele klyngen, et etterslep i planleggeren eller CPU-en på én vert i en monitor for én vert). Å gruppere slike målinger gir nøyaktig én serie og endrer ingenting utenom varslenes titler.

Grupperingsattributtets verdier er også tilgjengelige som [malvariabler](/docs/monitor/incident-alert-templating) i tittelen, beskrivelsen og utbedringsnotatene for varselet eller hendelsen: gruppering etter `host.name` lar tittelen lyde `Disk almost full on {{host.name}}`.

## Varsle om et PromQL-uttrykk

Et trinn kan følge med på et PromQL-uttrykk i stedet for målingsspørringer: spørrespråket til Prometheus, over målingene i prosjektet ditt, som på siden [PromQL](/docs/telemetry/promql). Hver serie uttrykket returnerer, vurderes for seg, slik seriene i en gruppert spørring gjør: den åpner sitt eget varsel eller sin egen hendelse, som løses når serien blir frisk igjen eller ikke lenger returneres.

:::steps
### Bytt til PromQL

I **Måling å følge med på** klikker du på **PromQL**. **Spørringsbygger** fører tilbake til målingsspørringene.

### Skriv uttrykket

Skriv det, for eksempel `sum by (job) (rate(http_requests_total{status=~"5.."}[5m]))`, eller start fra **Legg til et målingsnavn**. Diagrammet under tegner hver serie over tidsvinduet og sier hva som er galt med et uttrykk som ikke kjører, og [hvorfor et uttrykk ikke finner noe](/docs/telemetry/promql#når-en-spørring-ikke-finner-noe).

### Fastsett regelen

I **Når det skal varsles** velger du under **Målt som** hvordan hver serie måles, og deretter et **Tidsvindu**, en **Betingelse** og en **Verdi**, som for målingsspørringer. Uttrykket evalueres hvert minutt i vinduet, så **Hver verdi (hele vinduet)** over **Siste 5 minutter** krever at en serie overskrider i fem minutter, slik `for: 5m` gjør i en varslingsregel i Prometheus. Et vindu på mer enn en time evalueres i stedet 30 til 60 ganger med like store mellomrom, et døgns hvert 24. minutt: det som skjer mellom to av dem, blir ikke sett.
:::

- **En sammenligning i uttrykket** beholder bare seriene den gjelder for: `rate(errors_total[5m]) > 0.1` returnerer seriene over 0.1, og ingen andre. Klikk på **Flytt til Når det skal varsles** for å gjøre den til regelens sammenligning, så diagrammet viser hver serie og regelen vurderer hver enkelt. Så lenge sammenligningen står i uttrykket, krever **Hver verdi (hele vinduet)** at den stemmer hvert minutt som evalueres. Et minutt der den ikke stemmer, selv om dataene er der, starter ventetiden på nytt og løser varselet, som i Prometheus, og loggen til monitoren nevner det minuttet. Et minutt uten data gjør ingen av delene.
- **Hver serie vurderes ved hver kontroll.** Én kontroll beholder opptil 60 000 datapunkter, for eksempel dem fra 1 000 serier over en time eller fra 12 000 over 5 minutter. Når uttrykket returnerer flere, beholder den først seriene med et åpent varsel eller en åpen hendelse, så dem som oppfyller et kriterium. Bare når disse alene er for mange, utelates noen av dem: ingenting åpnes eller løses for dem i den kontrollen, og loggen til monitoren sier hvor mange de er. Aggreger da uttrykket med `sum by (...)`, legg til etikettmatchere, eller gjør tidsvinduet kortere.
- **Grensene for alle PromQL-spørringer gjelder**, over målingene til tjenestene monitoren nevner, eller til hele prosjektet når den ikke nevner noen.
- **Diagrammene tegner uttrykket.** Kortet øverst på monitorens side **Oversikt** tegner hver serie uttrykket returnerer, og en hendelse eller et varsel den åpner, tegner den ene serien som åpnet den, med kriteriets verdi som en linje og siden som varsler skravert. De leser uttrykket slik du har lov til å lese det, med de samme grensene som siden [PromQL](/docs/telemetry/promql).
- **Statusendringene lenker til seriens logger og traser.** **Vis årsak** på monitorens **Statustidslinje** og varslingen om endringen slutter med lenker til loggene og trasene for serien som satte statusen. Lenkene filtrerer etter attributtene som etikettene til serien kom fra, slik logger og spans lagrer dem: `resource_host_name` er `resource.host.name`, og `job` er navnet på tjenesten dens. En etikett som ikke kommer fra nøyaktig ett attributt, utelates: en som uttrykket laget, slik `label_replace` gjør, en som bare målinger har, som `le` og `quantile`, og en som to attributter med ulike navn laget. Hver lenke sier hva den filtrerer etter, og hva den utelater.
- **Avviksbetingelsene tilbys ikke**: et uttrykk har ingen egen historikk å sammenligne med. Det har prognosebetingelsene.

## Feilsøking

:::details Diagrammet viser en overskridelse, men monitoren varslet ikke
Sjekk først **Målt som**: **Hver verdi (hele vinduet)** samsvarer bare når hvert datapunkt i tidsintervallet overskrider verdien, og **Gjennomsnittet** jevner ut en kort topp. **Hver verdi (hele vinduet)** venter også til en serie har data for hele tidsintervallet, så en vert eller deployment som nettopp har begynt å sende data, blir ikke bedømt ennå. Sjekk deretter at regelen leser spørringen eller formelen du mener (`a` er ikke formelen `c`), og at **Verdi** er i enheten du tror.
:::

:::details Målingen sluttet å komme, og ingenting skjedde
Et tidsintervall uten datapunkter er ikke en verdi på 0. Med **Hvis det ikke finnes data** på standardverdien, **Ingenting**, samsvarer ikke regelen. Sett det til **Varsle, som om den samsvarte** under **Flere felt** i **Når det skal varsles** for å bli varslet om stillhet.
:::

:::details Jeg får ett varsel for hele flåten
Spørringen har ingen **Grupper etter**, så alle verter slås sammen til ett tall. Grupper spørringen etter vert-, container- eller monteringspunktattributtet (se [Varsler per serie](#varsler-per-serie-group-by)).
:::

:::details Et avvikskriterium utløses aldri
Det lærer fortsatt: timen i uken det sammenligner med, har ikke to ukers historikk ennå. En spørring som er filtrert eller gruppert etter et attributt, lærer av sin egen serie, så en ny vert eller pod må lære, uansett hvor lenge målingen har rapportert. En persentil av et histogram, med mindre den er av en `_bucket`-måling fra Prometheus, fortsetter å lære for alltid, og det samme gjør en sum, en telling eller en spørring på et histogram som er filtrert eller gruppert etter et attributt, hvis målingene dine beholdes i under to uker: det finnes ingen historikk å sammenligne dem med.
:::

## Neste steg

:::cards
- [Hendelse- og varslingsmaler](/docs/monitor/incident-alert-templating): Sett verten og verdien inn i varslenes titler.
- [Logg-monitor](/docs/monitor/logs-monitor): Bli varslet om loggmengde og -innhold, per gruppe.
- [Verts-monitor](/docs/monitor/host-monitor): Ferdige sjekker av CPU, minne og disk for vertene dine.
- [OpenTelemetry](/docs/telemetry/open-telemetry): Send målinger til OneUptime.
:::
