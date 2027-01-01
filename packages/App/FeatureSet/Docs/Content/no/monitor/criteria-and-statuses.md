# Kriterier og statuser

En monitors kriterier avgjør hva hver kontroll betyr: om monitoren er oppe eller nede, og om OneUptime erklærer en hendelse eller oppretter et varsel. Statuser er prosjektets liste over hva en monitor kan være, fra **I drift** til **Offline**. Denne siden forklarer begge deler for alle monitortyper; hver types egen side viser filtrene den tilbyr.

:::cards
- [Slik avgjør kriteriene](#slik-avgjør-kriteriene): Ovenfra og ned: det første samsvaret handler, og det første som endrer statusen, setter den.
- [Hva et kriterium inneholder](#hva-et-kriterium-inneholder): Filtre, en samsvarsbetingelse, handlinger og innstillinger.
- [Vurdere et vindu av sjekker](#vurdere-et-vindu-av-sjekker): Tell mislykkede sjekker, oppdag ustabilitet, les av en persentil.
- [Endre en monitors kriterier](#endre-en-monitors-kriterier): Rediger, legg til, omorganiser og test kriterier.
- [Monitorstatuser](#monitorstatuser): De innebygde statusene og dine egne statuser.
:::

## Slik avgjør kriteriene

Hver gang en monitor kontrolleres, vurderer kriteriene resultatet fra toppen av listen og nedover. Det første kriteriet der filtrene samsvarer, avgjør hva som skjer: det erklærer hendelsene sine, oppretter varslene sine og endrer, når det er satt til det, monitorens status. Kriteriene under det blir bare sett på når det ikke endrer noen status, og da bare for statusen. Samsvarer ingen, går monitoren til sin **Standard monitorstatus**. Den beholder i stedet statusen sin så lenge et kriterium som bringer den tilbake, ennå ikke har samsvart: se [Når et kriterium gjenopprettes](#når-et-kriterium-gjenopprettes).

```mermaid title="Slik vurderes hver kontroll"
flowchart TB
    R["Resultatet av<br/>en kontroll"] --> C1{"Første<br/>kriterium:<br/>samsvarer<br/>filtrene?"}
    C1 -->|"Ja"| A["Det kriteriet handler:<br/>erklærer hendelsene sine<br/>og oppretter varslene"]
    C1 -->|"Nei"| C2{"Neste kriterium:<br/>samsvarer<br/>filtrene?"}
    C2 -->|"Ja"| A
    C2 -->|"Ingen samsvarte"| D["Monitoren<br/>går til<br/>sin standardstatus"]
    A --> Q{"Endrer det<br/>statusen?"}
    Q -->|"Ja"| S["Det setter<br/>statusen"]
    Q -->|"Nei"| N["Det første kriteriet<br/>under det som samsvarer<br/>og endrer statusen,<br/>setter den, ellers går<br/>monitoren til sin<br/>standardstatus"]
```

Rekkefølgen er en del av regelen. En ny monitor lister kriteriene sine fra det verste tilfellet: offline, så en advarsel der typen har en (et sertifikat eller et domene som snart utløper), så tilkoblet. Et bredt friskt kriterium, som **Er tilkoblet** satt til **Sann**, samsvarer med nesten hver kontroll, så det kommer sist: over de andre ville det samsvare først hver gang, og de andre ville aldri handle.

Et kriterium som samsvarer, men ikke endrer noen status, for eksempel et som bare oppretter et varsel, avgjør ingen status. Varselet åpnes og løses som ethvert kriteriums varsel, og kriteriene under det som endrer statusen, vurderes bare for statusen, i sin rekkefølge: det første av dem som samsvarer, setter statusen og åpner ingenting ved den kontrollen. Samsvarer ingen av dem, går monitoren til sin **Standard monitorstatus**, som når ingen kriterier samsvarer. Et nettsted som er oppe igjen, men tregt, står derfor på **I drift** med varselet åpent, uansett hvilken status en tidligere kontroll etterlot det i. For en ny monitor er standarden **I drift**; endre den under **Flere felt**, under kriteriene.

En monitor som er skrevet via API-et eller Terraform, kan ha flere trinn, som hver kontrolleres og vurderes etter sine egne kriterier. Den har den verste statusen som den siste kontrollen av et av trinnene fører til, så et trinn som er i orden, skjuler ikke et som er nede. Når alle trinnene er i orden, går den tilbake til sin **Standard monitorstatus**.

> [!NOTE]
> Et kriterium som samsvarte først og ikke endret noen status, lot tidligere monitoren bli i statusen den hadde, så lenge det fortsatte å samsvare: en svitsj som den anbefalte varslingspakken overvåker, gikk glipp av én polling, kom tilbake med en port over 80 % og ble værende **Offline**, med statussiden rød, så lenge porten var travel. Nå er det bare kriteriene som endrer statusen, som avgjør den. En monitor der alle kriteriene endrer statusen, vurderes nøyaktig som før. Det samme gjelder hvilket kriterium som erklærer hendelsene til en kontroll og oppretter varslene: på en monitor som stopper ved det første samsvaret, er det fortsatt det første kriteriet som samsvarer.

> [!NOTE]
> En monitor som åpner en hendelse eller et varsel per vert, container, disk eller grensesnitt, vurderer alle kriterier ved hver kontroll, slik at to verter kan samsvare med to ulike kriterier samtidig. Det er en monitor der spørringen har en **Grupper etter**, som en målings- eller loggmonitor, eller et kriterium som angir `*` for hver disk eller hvert grensesnitt. Det samme gjelder en målingsmonitor som følger med på et PromQL-uttrykk: hver serie uttrykket returnerer, vurderes for seg. En monitor for innkommende forespørsler som grupperer hendelser etter et payload-felt, stopper likevel ved det første samsvaret.
>
> En slik monitor har likevel én status, satt av det første kriteriet som samsvarer blant dem som endrer statusen. Et kriterium som bare bringer den tilbake til **Standard monitorstatus** og ikke åpner noen hendelse eller noe varsel, venter på vertene som oppfylte et kriterium som setter en annen status: det samsvarer når hver av dem oppfyller det, uansett hva de andre vertene gjør. Inntil da beholder monitoren statusen sin, også når ingen kriterier som endrer statusen samsvarer, mens hendelsene og varslene til hver vert fortsatt løses hver for seg.
>
> Kriterier som kontrollerer det samme, er nivåer av samme sjekk: de leser de samme verdiene, for eksempel samme måling, disk, grensesnitt eller tabell, og skiller seg bare i tersklene, som et kritisk nivå over 95 % og et advarselsnivå over 80 %. En vert i begge nivåene får én hendelse og ett varsel, fra det første nivået som treffer den, så sett det mest alvorlige nivået først; vertens **Overvåkingslogger** sier hvilket nivå det andre overlot den til. Kriterier som kontrollerer ulike ting, åpner hver sin egen hendelse eller sitt eget varsel for verten: en varm CPU og et fullt minne er to varsler, og det samme er en travel port og en port som logger feil på en nettverksenhet. Tidligere var de ett, fordi det første kriteriet som samsvarte, tok verten uansett hva det kontrollerte, så det andre varselet åpnet seg først når det første sluttet å samsvare.

## Hva et kriterium inneholder

Åpne et kriterium: det har et navn og tre seksjoner, som hver kan slås sammen til et sammendrag på én linje.

| Del | Hva den inneholder |
| --- | --- |
| **Kriterienavn** | Navnet i listen over kriterier og i rotårsaken til hver hendelse og hvert varsel kriteriet åpner. **Legg til kriterier** gir et nytt kriterium navn etter filtrene, og navnet følger dem til du skriver ditt eget. |
| **Filtre** | Hva kontrollen må vise, som ett eller flere filtre. Kubernetes- og målingsmonitorer kaller dem **Varselsregler**. |
| **Handlinger** | Hva som skjer når filtrene samsvarer: endre statusen, opprette et varsel, erklære en hendelse eller en kombinasjon. |
| **Innstillinger** | **Aktiver disse kriteriene**, en valgfri **Beskrivelse**, når det gjenopprettes og når det evalueres, og, på monitorer for innkommende forespørsler, **Grupper hendelser og varsler etter et felt i payloaden**. |

### Filtre

Et filter leser én ting fra kontrollen og sammenligner den: en **Filtertype** (hva som leses, som **Statuskode for svar**), et **Filtervilkår** (hvordan det sammenlignes, som **Større enn**) og en **Verdi**. Monitorer som sammenligner målinger, som Kubernetes- og målingsmonitorer, ber i stedet om en **Betingelse** og en **Terskel**. Hver monitortype tilbyr sine egne filtertyper, som står på siden for typen, for eksempel [Nettsted-monitor](/docs/monitor/website-monitor#overvåkingskriterier).

Fra to filtre og oppover vises **Samsvarsbetingelse** under dem: **Alle** betyr at hvert filter må samsvare, **Hvilken som helst** at ett er nok. Når et filter angir `*` for hver disk eller hvert grensesnitt, samsvarer **Alle** for hver av dem som alle filtrene samsvarer for. Med **Hvilken som helst** gjelder hvert filter det som det handler om: hvert grensesnitt som er nede, får sin egen hendelse, en enhet som mister pakker, får bare én, og hver av dem løses for seg. Et nytt kriterium starter på **Alle**.

Filtre som måler hver kontroll, som **Er tilkoblet**, **Statuskode for svar** og **Svartid (i ms)**, tilbyr **Evaluer disse kriteriene over en tidsperiode**. Det vurderer et vindu av nylige kontroller i stedet for bare den siste, og starter på de siste 5 minuttene med **Alle verdier**, som først samsvarer når hver kontroll i vinduet har samsvart. Vinduet kan være opptil 24 timer langt og telle sjekkene, slik [Vurdere et vindu av sjekker](#vurdere-et-vindu-av-sjekker) forklarer. Se [Evaluering over en tidsperiode](/docs/monitor/website-monitor#evaluering-over-en-tidsperiode).

En monitor kan ha opptil 500 kriterier med til sammen opptil 1 000 filtre, og verdien i et filter kan være opptil 10 000 tegn lang. I en monitor med flere trinn gjelder det for hvert trinn. Del en større opp i flere monitorer.

### Handlinger

Hver handling er en bryter under **Handlinger**:

| Bryter | Hva den gjør |
| --- | --- |
| **Når filtre samsvarer, endre monitorstatus.** | Flytter monitoren til statusen som er valgt i **Endre monitorstatus til**. |
| **Når filtre samsvarer, opprett et varsel.** | Oppretter varslene som er satt opp under **Opprett varsel**. Et varsel gir teamet ditt beskjed og vises aldri på en statusside. |
| **Når filtre samsvarer, erklær en hendelse.** | Erklærer hendelsene som er satt opp under **Opprett hendelse**. Statussidene dine kan vise dem. |

En hendelse eller et varsel ber om en tittel, en **Alvorlighetsgrad** og, sammenslått, en beskrivelse, eiere, etiketter og vaktpolicyer. Titler og beskrivelser kan inneholde verdier fra kontrollen, som `{{monitorName}}`: se [Hendelse- og varslingsmaler](/docs/monitor/incident-alert-templating). For å tilkalle noen når kriteriet samsvarer, velger du en policy under **Vakt**: se [Vaktpolicyer](/docs/on-call/policies).

### Innstillinger

**Aktiver disse kriteriene** er slått på for hvert nytt kriterium. Slå det av for å beholde et kriterium uten å bruke det: det hoppes over ved hver kontroll, endrer ingen status, åpner ingenting, og overskriften viser **Deaktivert**.

**Grupper hendelser og varsler etter et felt i payloaden** åpner én hendelse per verdi som finnes i en innkommende forespørsel, slik at én webhook-adresse kan holde flere hendelser åpne. Se [Slå på hendelsesgruppering](/docs/monitor/incoming-request-monitor#slå-på-gruppering-av-hendelser).

**Gjenopprett bare når en egen betingelse er oppfylt** og **Evaluer disse kriteriene bare på bestemte dager og tider** er slått av for et nytt kriterium. Se [Når et kriterium gjenopprettes](#når-et-kriterium-gjenopprettes) og [Bare på bestemte dager og tider](#bare-på-bestemte-dager-og-tider).

## Vurdere et vindu av sjekker

Med **Evaluer disse kriteriene over en tidsperiode** avkrysset angir **Evaluer** hvordan sjekkene i vinduet vurderes, og **For de siste** hvor langt vinduet er, fra 2 minutter til 24 timer. Filterets egen betingelse, for eksempel **Er tilkoblet** satt til **Usann**, sier hva hver sjekk må vise.

| Evaluer | Samsvarer når |
| --- | --- |
| **Alle verdier** | Hver sjekk i vinduet oppfylte betingelsen. |
| **Minst én verdi** | Minst én sjekk i vinduet oppfylte betingelsen. |
| **Gjennomsnitt**, **Sum**, **Maksimumsverdi**, **Minimumsverdi** | Den verdien av vinduets verdier oppfyller betingelsen, for eksempel en gjennomsnittlig responstid over 300 ms. |
| **Persentil** | Persentilen som er valgt under **Persentil**, fra p50 til p99, oppfyller betingelsen: p95 over 300 ms betyr at de tregeste 5 % av sjekkene ligger over 300 ms. |
| **Antall** | Antallet sjekker som oppfylte betingelsen, sammenlignes slik det er satt under **Sjekker som samsvarer**: for eksempel **Større enn** 30. |
| **Prosentandel** | Andelen deres av vinduets sjekker sammenlignes slik det er satt under **Andel sjekker som samsvarer**: for eksempel **Større enn** 10 %. |
| **Statusskifter** | Antall ganger sjekkene skiftet mellom å oppfylle betingelsen og ikke, sammenlignes slik det er satt under **Antall skifter**. En enhet som går ned og kommer opp igjen, skifter to ganger. |
| **Forrige sjekk** | Denne sjekken sammenlignet med den forrige sjekken fra samme sonde: for eksempel en svartid som ligger mer enn 50 % over den, eller et nettsted som er nede nå og ikke var det før. Se [Sammenligne en sjekk med den forrige](#sammenligne-en-sjekk-med-den-forrige). |

En setning under vinduets innstillinger gjengir filteret slik det er satt: «Sjekk: "Er tilkoblet" er usann ved flere enn 30 sjekker i den siste perioden på 8 timer».

- **Hver sonde for seg.** **Antall**, **Prosentandel** og **Statusskifter** teller sjekkene fra sonden som utførte sjekken, så en monitor som sjekkes fra tre sonder, teller ikke tre ganger så fort, og sondene må deretter være enige som for ethvert kriterium.
- **Et vindu som ennå ikke er fullt.** Til sjekkene når tilbake til starten av vinduet, har en monitor som nettopp har startet, færre sjekker enn den vil få. **Antall** og **Statusskifter** samsvarer tidlig når de allerede er forbi **Større enn** eller **Større enn eller lik**, siden flere sjekker bare øker dem; alt annet venter på et fullt vindu.
- **Et vindu uten sjekker.** Så lenge vinduet ikke har sjekker eller ennå ikke er fullt, avgjør **Hvis ingen data**: **Ignore** venter, **Utløser** samsvarer, og **Treat As Zero** vurderer det som om de manglende sjekkene ikke hadde oppfylt betingelsen.

Gjennomsnitt og persentiler leser verdiene fra alle sonders sjekker, slik **Gjennomsnitt** alltid har gjort. **Antall**, **Prosentandel** og **Statusskifter** tilbys for hvert filter som tilbys et vindu: på Website-, API-, Ping-, IP- og Port-monitorer, for en servers CPU, minne, disker og last, for en nettverksenhets **SNMP-enhet er tilkoblet** og responstid, for en SSL-sertifikat-monitors **Dager til utløp**, og på DNS-, NTP-, database-, eksterne statusside- og sondestatusmonitorer. **Er tilkoblet** for en Server-monitor telles ikke: den vurderes ut fra tiden siden serveren sist rapporterte. Metrics- og andre telemetrimonitorer vurderer i stedet tidsrommet for spørringen sin, med spørringens egen aggregering, som også leser persentiler.

### Eksempel: et tilgangspunkt som er nede, og et som er ustabilt

En Ping-monitor sjekker et tilgangspunkt på kontoret hvert minutt. Før vinduer kunne telle sjekker, så et tilgangspunkt som stadig falt ut, ut som et som var nede, eller som ingenting. Disse tre kriteriene, i denne rekkefølgen, skiller de to:

| Kriterium | Filter | Evaluer | Endrer statusen til |
| --- | --- | --- | --- |
| Tilgangspunktet er nede | **Er tilkoblet** er **Usann** | **Alle verdier**, **For de siste** 5 minutter | **Offline**, og erklærer en utfallshendelse |
| Tilgangspunktet er ustabilt | **Er tilkoblet** er **Usann** | **Statusskifter**, **Større enn** 5, **For de siste** 1 time | **Redusert**, og erklærer en ustabilitetshendelse |
| Tilgangspunktet er tilkoblet | **Er tilkoblet** er **Sann** | Ikke over en periode | **I drift** |

For det andre slår du på **Gjenopprett bare når en egen betingelse er oppfylt** med **Statusskifter**, **Mindre enn eller lik** 1, **For de siste** 1 time: ustabilitetshendelsen forblir åpen til tilgangspunktet har vært stabilt i en time, i stedet for å lukkes det første minuttet det er oppe. For å varsle når det feiler mer enn 30 ping på 8 timer, setter du i stedet det andre kriteriet til **Antall**, **Større enn** 30, **For de siste** 8 timer.

### Sammenligne en sjekk med den forrige

**Forrige sjekk** sammenligner hver sjekk med den forrige sjekken fra samme sonde, og for en disks bruk fra samme disk. **For de siste** er hvor lenge siden den sjekken kan være, så sett den lengre enn overvåkingsintervallet. Den tilbys for de samme filtrene som **Antall**. Den tilbys også for **Verdi for DNS-post**, der den sammenligner hele DNS-svaret med svaret ved forrige sjekk, med **Ikke lik** eller **Lik**: se [Når DNS-svaret endrer seg](/docs/monitor/dns-monitor#når-dns-svaret-endrer-seg).

En målt verdi, for eksempel en svartid, slår til når den ligger mer enn endringen under **Endring fra forrige sjekk** over den forrige sjekken, med **Større enn**, eller under den, med **Mindre enn**. Endringen er en **Verdi i sjekkens egen enhet**, for eksempel 200 ms, eller en **Prosent av forrige sjekk**, for eksempel 50 %, og 0 slår til ved enhver økning eller nedgang. **Lik** og **Ikke lik** sammenligner med selve den forrige verdien.

Et filter som er sant eller usant, for eksempel **Er tilkoblet**, og et filter på brødteksten, en header eller et uttrykk slår til ved sjekken som begynte å oppfylle betingelsen: **Er tilkoblet** satt til **Usann** slår til ved sjekken der nettstedet gikk ned, og ikke igjen før neste gang det går ned.

I begge tilfeller slår det til ved én sjekk, og ved den neste slutter kriteriet å virke. Skal det holde statusen det setter, eller la hendelsen sin stå åpen, gi det en egen gjenopprettingsbetingelse: se [Når et kriterium gjenopprettes](#når-et-kriterium-gjenopprettes).

Uten noen forrige sjekk i vinduet, som ved monitorens første sjekk, for en sonde som nettopp er lagt til, eller etter et opphold, avgjør **Hvis ingen data**: **Ignore** slår ikke til, **Utløser** slår til, og **Treat As Zero** sammenligner som om den forrige sjekken hadde lest 0, eller ikke hadde oppfylt betingelsen.

Setningen under vinduets innstillinger gjengir det: «Sjekk: "Svartid (i ms)" ligger mer enn 50 % over forrige sjekk», eller «Sjekk: "Er tilkoblet" er usann ved denne sjekken, men ikke ved den forrige».

## Når et kriterium gjenopprettes

Et kriterium slutter å virke så snart filtrene slutter å samsvare: ved den sjekken løses hendelsen og varselet, når **Løs hendelse automatisk** og **Løs varsel automatisk** er slått på, og monitorens status følger kriteriene som samsvarer da.

**Gjenopprett bare når en egen betingelse er oppfylt** holder kriteriet gjeldende etter at filtrene slutter å samsvare, til filtrene under **Gjenopprettes når** samsvarer. De starter som det motsatte av kriteriets filtre, over de siste 10 minuttene, og kan bruke alt et filter tilbyr, for eksempel et vindu som teller sjekker. Et kriterium er gjeldende så lenge monitoren har statusen det setter, eller en hendelse eller et varsel det erklærte, er åpent. Mens det holder, er det et samsvar på sin plass i listen: et kriterium over det som samsvarer, tar likevel over.

Når ingen kriterier som endrer statusen samsvarer, beholder en monitor som et kriterium har flyttet bort fra **Standard monitorstatus**, statusen den har, så lenge den også har et kriterium som bare bringer den tilbake til den statusen og ikke åpner noe. Det er gjenopprettingsmarginen: malene utløses over 90 % og kommer tilbake ved 81 % eller lavere, så ved 89 % blir monitoren der den er. Hendelsene og varslene løses likevel når deres eget kriterium slutter å samsvare. En monitor uten et slikt kriterium går til **Standard monitorstatus**, slik den alltid har gjort.

## Bare på bestemte dager og tider

**Evaluer disse kriteriene bare på bestemte dager og tider** setter dagene, **Starttidspunkt** og **Sluttidspunkt** og **Tidssone**, som starter som din. Utenfor disse tidene hoppes kriteriet over som et deaktivert kriterium: det samsvarer med ingenting, så det det åpnet, løses, og evalueringsloggen sier at det var utenfor tidene sine. Tidene leses på klokken i den tidssonen, så 08:00 forblir 08:00 etter at klokken stilles, og tider som slutter tidligere enn de starter, varer inn i neste morgen.

Aktive timer som skrives med API-et, Terraform eller MCP-serveren, ligger på dagene de nevner: `startTime` og `endTime` i hvert ukentlige tidsrom må falle på `startDay` og `endDay` i kriteriets `activeHoursTimezone`, ellers avvises skrivingen med en `400` som nevner kriteriet og tidsrommet og gir et tidspunkt på den nevnte dagen som kan sendes. En dag som utelates, fylles ut fra tiden. En oppgradering av OneUptime flyttet hvert lagret tidsrom der tidene falt på en annen dag enn den det nevnte, og ikke på den dagen i noen tidssone, over til dagen det nevner, på samme klokkeslett, og sa det i monitorens feed. Et tidsrom som en tidssone kunne forklare, ble stående uendret, så kriteriet evalueres som før: kriteriet viser **Aktive timer å sjekke** ved siden av tidene sine, og innstillingene forteller hva tidsrommet ble lagret som. Velg dagene du mener, og lagre deretter monitoren.

## Når hendelser og varsler åpnes og lukkes

Et kriterium som erklærer hendelser, åpner én når det samsvarer. Når monitoren kommer seg, lukkes hendelsen av seg selv hvis kriteriet sier det.

```mermaid title="Livet til en hendelse som et kriterium erklærer"
flowchart TB
    M["En kontroll samsvarer<br/>med kriteriet"] --> Q{"Er den erklærte<br/>hendelsen fortsatt åpen?"}
    Q -->|"Ja"| N["Ingenting nytt åpnes"]
    Q -->|"Nei"| O["En ny hendelse åpnes"]
    O --> K["En senere kontroll<br/>samsvarer med et annet<br/>kriterium, eller ingen"]
    N --> K
    K --> R{"Automatisk løsning<br/>slått på?"}
    R -->|"Ja"| X["Hendelsen løses"]
    R -->|"Nei"| H["Den forblir åpen til<br/>noen løser den"]
```

- **Én om gangen.** Så lenge en hendelse som et kriterium har erklært fortsatt er åpen, erklærer ikke det samme kriteriet en ny når det samsvarer igjen. Varsler fungerer på samme måte. En monitor som grupperer etter vert eller payload-felt, holder én åpen per vert eller verdi, og et kriterium på en monitor for innkommende e-post med **Åpne en ny hendelse for hver e-post** åpner én per e-post.
- **Lukking.** Ved en senere kontroll der et annet kriterium samsvarer, eller ingen, løses en hendelse der kriteriet har **Løs hendelse automatisk** slått på, og det samme gjelder et varsel med **Løs varsel automatisk**. Begge ligger under **Flere felt** i hendelsen eller varselet, og kriteriene en ny monitor starter med, har dem slått på.
- **Når tidligere data ikke kan leses.** Noen filtre trenger data fra før sjekken: et filter som ser på et vindu av sjekker, eller et som sammenligner med det normale. Så lenge OneUptime ikke kan lese disse dataene, vurderes ikke et slikt kriterium, med mindre de andre filtrene avgjør det: Det åpner ingenting, det som det har åpnet, forblir åpent, og en status det har satt, blir stående. Monitorens **Overvåkingslogger** forteller hvilket filter det var. Varer det i en time, får monitorens eiere beskjed én gang. Det samme gjelder et [JavaScript-uttrykk](/docs/monitor/javascript-expression) som trenger mer tid eller minne enn det har lov til å bruke.
- **Kriteriet som handler.** På en monitor som stopper ved det første samsvaret, erklærer det første kriteriet som samsvarer, hendelsene til kontrollen og oppretter varslene, også når det ikke endrer noen status og et kriterium under det setter statusen. Det åpner ingenting ved kontrollen: plasser kriteriene som endrer statusen, over dem som bare varsler, det verste først, slik en ny monitors er, så kommer statusen til en kontroll og hendelsen fra samme kriterium.
- **Flere sonder.** En monitor som kontrolleres av mer enn én sonde, endres bare når sondene er enige. Se [Slik evalueres kriteriene](/docs/monitor/create-monitor#slik-evalueres-kriterier).
- **En overordnet monitor som er nede.** På en monitors side **Konfigurasjon → Avhengigheter** angir **Avhenger av monitorer** monitorene den er avhengig av. Så lenge én av dem har en status som står i **Undertrykk når overordnet status er** (enhver offline-status, hvis feltet står tomt), åpner monitoren ingen hendelser eller varsler. Statusen endres fortsatt, og det som er åpent, løses fortsatt.
- **Planlagt vedlikehold.** En monitor i en vedlikeholdshendelse som pågår, kontrolleres ikke, så kriteriene kjører ikke. Se [Planlagt vedlikehold – Oversikt](/docs/scheduled-maintenance/index).

For å se hvordan en kontroll ble vurdert, åpner du monitorens **Oversikt**: kortet **Monitor-sammendrag** viser hvilket kriterium som samsvarte og hva hvert kriterium gjorde, også en hendelse som ble hoppet over fordi en allerede var åpen. På en monitor som kontrollerer målinger (en målingsmonitor, eller en monitor for en vert, Kubernetes, Docker, Proxmox eller annen infrastruktur) tegner kortet øverst i oversikten disse målingene i et diagram, med verdien i hvert kriterium som en linje, så du ser hvor nær de er å samsvare.

## Hvem som får beskjed når den går ned

**Når den går ned** forteller i noen få setninger hva som skjer når monitoren svikter, og hvem som får beskjed: statusen den setter, hendelsen eller varselet den åpner, hvem som får e-post, og hvem den tilkaller, med navn. Alt som ville hindre noen i å få beskjed, står på sin egen linje, med en lenke til siden der det rettes. Du finner det i en monitors **Oversikt**, under kriteriene på siden **Kriterier**, i kriterietrinnet i **Opprett monitor** for monitoren du setter opp, og i det veiledede oppsettet for nettsteder.

Det finner kjeden slik en ekte hendelse eller et ekte varsel gjør: med prosjektets eierregler, personvernregler, etikettregler og vaktregler, hendelsesregelen for varsler som gjør et varsel til en hendelse, og hvem den første eskaleringsregelen i hver vaktpolicy når akkurat nå. En vaktregel som spør hvem som eier et varsel (**Eier av varsel**), sammenlignes med eierne varselet får: personene og teamene kriteriene oppgir, eierne av nettverksenheten monitoren overvåker, og dem eierregler legger til. En plassholder i tittelen som bare en kontroll fyller ut, vises slik den er skrevet. **Vis kjeden** åpner den rad for rad:

| Rad | Hva den sier |
| --- | --- |
| **Status** | Statusen kriteriene setter. |
| **Åpner** | Hendelsen eller varselet, alvorlighetsgraden i parentes og tittelen. |
| **E-poster** | Hvem e-posten om opprettelsen når: eierne, eierne som eierregler legger til, eller Prosjekteierne når den ikke har noen. Den som tilkallingen når først, får ikke også e-posten som eier. |
| **Eierregler** | Eierreglene som legger til eiere. |
| **Privat** | Hvorfor den er privat: en personvernregel eller kriteriene. En privat hendelse vises ikke på noen statusside og gir ingen abonnenter beskjed, og bare eierne, Prosjekteierne og Prosjektadministratorene kan se den. |
| **Etikettregler** | Etikettreglene der etikettene endrer hvilke vaktregler som tilkaller. |
| **Vaktregler** | Vaktreglene som samsvarer med den. For en regel som sammenligner hvem som eier et varsel, står det hvilken eier som får den til å samsvare. |
| **Vaktpolicy** | Hver policy disse reglene kjører: hvem den første og de senere eskaleringsreglene når akkurat nå og hvordan, om den gjentas, og hvem den ikke når, og hvorfor. |
| **Statussider** | Statussidene som viser den, hver med monitorgruppen siden viser monitoren gjennom. |
| **Chatkanaler** | Samsvarende varslingsregler for Slack, Microsoft Teams, Mattermost og Matrix som sender meldinger ved statusendringer, hendelser eller varsler. |
| **Grupperingsregel** | Varsel- eller hendelsesgrupperingsregelen som grupperer den i en episode, og hvem episoden tilkaller: episodevaktreglene som samsvarer med den, episodeetikettreglene der etikettene får dem til å samsvare, og hver policy den tilkaller gjennom, med hvem policyen når akkurat nå. Raden sier også hvem episodens egen e-post om opprettelsen når, hvilke eierregler for episoder som legger til eierne, og hvilke varslingsregler for chat som skriver om den. En regel som først åpner episoden når flere samsvarende hendelser eller varsler pågår, sier hvor mange. Når **Varsle på episoden i stedet for hvert varsel** er slått på i en varselgrupperingsregel, sier raden også at varslene i episoden ikke selv tilkaller noen, sender e-post til eiere eller legger noe ut i chatten. Når **Vis episoder på statussiden** er slått på i en hendelsesgrupperingsregel, sier raden også hvilke statussider som viser episoden, eller at ingen gjør det fordi den er privat. |
| **Hendelsesregel** | For et varsel: hendelsesregelen for varsler som oppretter en hendelse fra det, straks eller når varselet har vært åpent en stund, og den hendelsen, beskrevet som enhver hendelse. |
| **Arbeidsflyter** | Aktiverte arbeidsflyter som utløses når denne monitoren oppdaterer status eller åpner en offentlig hendelse, et offentlig varsel eller en offentlig episode. |
| **Avhengigheter** | Overordnede monitorer denne monitoren avhenger av, med merknad når en for øyeblikket undertrykker varsler. |
| **Vedlikehold** | Pågående eller kommende planlagte vedlikeholdsvinduer som dekker denne monitoren. |

### Hva som hindrer at noen får beskjed

| Hva som hindrer det | Lenke |
| --- | --- |
| Ingen kriterier endrer statusen eller åpner en hendelse eller et varsel. | **Åpne kriterier** |
| Ingen tilkalles: ingen vaktregel samsvarer, eller prosjektet har ingen vaktpolicy ennå. | **Sett opp tilkalling** |
| Monitoren åpner varsler, og bare hendelser har vaktregler. | **Sett opp tilkalling** |
| En varselgrupperingsregel varsler på episoden i stedet for hvert varsel, og ingen vaktpolicy kjøres for episoden. | **Åpne grupperingsregler** |
| En vaktpolicy har ingen eskaleringsregler. | **Åpne vaktpolicy** |
| En vaktpolicy når ingen akkurat nå. | **Åpne vaktpolicy** |
| En vaktpolicy når ingen akkurat nå på et senere eskaleringsnivå. | **Åpne vaktpolicy** |
| En vaktpolicy har gjentakelse slått på med 0 gjentakelser, så den stopper etter én runde. | **Åpne vaktpolicy** |
| Noen som en policy tilkaller, kan ikke nås: vedkommende har reservert seg, har ingen verifisert metode, tilkalles bare der de siste tilkallingene ikke ble levert, eller har ingen regel for alvorlighetsgraden i et prosjekt uten reserveløsning. | **Åpne beredskap** |
| SMS, anrop, WhatsApp eller Telegram er slått av i prosjektet. | **Åpne varslingskanaler** |
| Prosjektet har ingen saldo igjen til SMS og anrop (OneUptime Cloud). | **Åpne fakturering** |
| Serveren kan ikke sende e-post eller SMS eller ringe ennå, eller push-varslinger er slått av på den. | **Åpne Admin-dashbordet**, for serverens administratorer |

Et varsel som en hendelsesregel for varsler gjør om til en hendelse som tilkaller noen, er ikke et brudd: Da kontrolleres hendelsens egne policyer i stedet. Det er heller ikke en hendelse eller et varsel der bare episoden som grupperingsregelen åpner, tilkaller noen: Da kontrolleres episodens policyer i stedet.

Eiere som ikke får e-post, står etter bruddene, hver med årsaken og stedet der de er oppgitt: noen som ikke er medlem av prosjektet, et team der ingen er medlem (**Åpne team**), eller et team fra et annet prosjekt, oppgitt i kriteriene (**Åpne kriterier**), på nettverksenheten monitoren overvåker (**Åpne nettverksenhet**) eller av en eierregel (**Åpne eierregler**). En episodes eiere står på samme måte, oppgitt i grupperingsregelen (**Åpne grupperingsregler**) eller av en eierregel for episoder. E-posten sendes likevel, til eierne den når eller til Prosjekteierne, så de er ikke brudd. Oppsettets helse viser dem også, som noe som er verdt å rette.

### Kontroller på nytt, og hva du kan se

Svaret er høyst ett minutt gammelt, og **Kontroller på nytt** finner det på nytt. Når en ny kontroll mislykkes, beholder kortet det siste svaret og forteller under hvorfor.

Kortet nevner bare det du har lov til å lese. En vaktpolicy, en regel, en statusside eller en monitorgruppe du ikke kan se, beholder plassen sin uten navnet. Om en privat hendelse, et privat varsel eller en privat episode du ikke vil kunne se, sier kortet bare at det åpnes, hvor alvorlig det er og at det er privat, med personvernregelen som gjør det privat. Når en eier kommer fra en nettverksenhet, vert, klynge eller tjeneste du ikke kan se, sier kortet at eiere du ikke kan se, også får e-post, uten navnene deres.

## Hva en hendelse eller et varsel tar vare på av kontrollen

En hendelse eller et varsel som en monitor åpner, tar vare på kontrollen som åpnet den, så du kan se hvorfor lenge etter at monitorens egne logger er borte. Under rotårsaken nevner **Evalueringsdetaljer** kriteriet som samsvarte, og for hvert filter som samsvarte, hva kontrollen fant. **Vis detaljer** legger til resten av bevisene, filtrene som ikke samsvarte, og selve kontrollen: forespørselen, når den kjørte, fra hvilken sonde og hva som kom tilbake. Det et filter fant, kan være:

- **Feltet.** Hvor et filter **Svartekst** samsvarte i et JSON-innhold, for eksempel `checks[1].status`, eller headeren der et filter **Verdi for svarhode** samsvarte.
- **Verdiene.** Hva hver verdi et **JavaScript-uttrykk** leser inneholdt da den ble evaluert, for eksempel `responseBody.status = "down"`.
- **Et utdrag.** Et kort stykke av svaret rundt treffet, med treffet markert: aldri hele innholdet.

Hemmeligheter og personopplysninger maskeres før noe tas vare på: headere som `Authorization`, `Cookie` og `Set-Cookie`, felt der navnet sier `password`, `token`, `key`, `session` eller `email`, og tekst som ser ut som et bearer-token, en JWT, et kortnummer eller en e-postadresse. Forespørselens URL er den monitoren ble satt opp med, så `{{monitorSecrets.NAME}}` forblir et navn, og en hemmelig spørringsverdi maskeres. Monitorens **Overvåkingslogger**, og enhver verdi en rotårsak siterer, maskeres på samme måte. En hendelse eller et varsel som er åpnet manuelt, eller før evalueringsdetaljer ble tatt vare på, har ingen.

> [!TIP]
> Når svarene fra en nettsted- eller API-monitor er sensitive i seg selv, slår du av **Behold svarinnhold** på kortet **Svarinnhold** på siden **Avansert → Innstillinger**. Overvåkingsloggene, hendelsene og varslene tar da vare på hvilke filtre som samsvarte, statuskoden og svartiden, og ingen del av svaret. En monitor for innkommende forespørsler har den samme bryteren for forespørslene den mottar: **Behold forespørselsinnhold**, på kortet **Forespørselsinnhold**. Bryteren gjelder for kontrollene som kjøres, og hendelsene og varslene som åpnes, etter at du endrer den. Den siste forespørselen i oversikten over en monitor for innkommende forespørsler følger bryteren med en gang. OneUptimes egen database har fortsatt hver sondes siste kontroll og den siste forespørselen i sin helhet til den neste kommer, fordi de vurderes på nytt; det bryteren utelater, vises ikke for noen.

## Hvor lang tid hver sjekk tar

Evalueringssammendraget for hver sjekk, under **Vis sammendrag** i monitorens **Overvåkingslogger** og for den siste sjekken på dens **Oversikt**, forteller når sjekken ble evaluert, hvor lang tid evalueringen tok og, for en monitor som vurderer hver vert, container eller gruppe for seg, hvor mange serier den vurderte. Tiden løper fra OneUptime begynte å lese dataene sjekken vurderer, til den skrev sjekkens logg: lesingen av dataene, vurderingen av kriteriene og åpningen av hendelser og varsler.

I **Overvåkingslogger** viser kolonnen **Sjekkens varighet** hvor lang tid hver sjekk tok, og markerer trege sjekker. En strek betyr at sjekkens varighet ikke ble registrert.

Når en evaluering tar for lang tid for monitoren sin, varsler sammendraget deg. For lang tid er mer enn en tidel av tiden mellom monitorens sjekker, aldri under 5 sekunder og aldri over ett minutt:

| Monitor sjekket | Varsler etter |
| --- | --- |
| Hvert minutt | 6 sekunder |
| Hvert 5. minutt | 30 sekunder |
| Hvert 10. minutt eller sjeldnere | 1 minutt |
| Når resultatene kommer inn, som ved innkommende forespørsler og e-poster | 5 sekunder |

En tidel gir en monitor rom til å vokse ti ganger før sjekkene går inn i hverandre og kommer på etterskudd, så du får vite det tidlig. Under 5 sekunder er en sjekk i orden, uansett hvor stor den er: å vurdere 16 000 serier tar omtrent 2,5 sekunder. Over ett minutt holder den en worker og databasene den leser like lenge, uansett intervall. Gjør den raskere ved å snevre inn filtrene i spørringene, gruppere etter færre attributter eller sjekke den sjeldnere.

## Når sonder sjekker

En sonde sjekker ikke alle monitorene sine i samme øyeblikk. Hver monitor har sitt eget minutt i intervallet sitt, beregnet ut fra monitorens ID: En som sjekkes hvert 5. minutt, kan bli sjekket kl. :01, :06 og :11, en annen kl. :03, :08 og :13. Dermed har en sonde omtrent like mange monitorer å sjekke fra minutt til minutt, i stedet for alle som sjekkes hvert 15. minutt, på én gang fire ganger i timen. Minuttet forblir det samme når OneUptime starter på nytt og etter en oppgradering, og alle sondene til en monitor sjekker den i samme minutt, så de kan bli enige om statusen.

Hver monitor beholder intervallet sitt: Sjekkene ligger nøyaktig like langt fra hverandre som før. Det som flytter seg, er når i intervallet de kjører, og det med mindre enn en time: En monitor som sjekkes hver dag, sjekkes i den første timen etter midnatt UTC. En monitor som sjekkes hvert minutt, har ikke noe annet minutt å flytte til, så for den endrer ingenting seg. Monitorens **Oversikt** viser når neste sjekk skal kjøre.

Vil du ha en monitor sjekket på nøyaktige tidspunkter, setter du intervallet via [API-et](/docs/api-reference/api-reference) eller [Terraform](/docs/terraform/quick-start) til et cron-uttrykk som nevner dem, i UTC. OneUptime følger det nøyaktig slik det er skrevet:

| Cron-uttrykk | Når monitoren sjekkes |
| --- | --- |
| `0,15,30,45 * * * *` | Hver time kl. :00, :15, :30 og :45 |
| `0 0-23 * * *` | Hver time, på hele timen |
| `0 0 * * 0-6` | Hver dag kl. 00:00 |
| `0 9 * * 1-5` | Mandag til fredag kl. 09:00 |

Et uttrykk som bare sier hvor ofte, blir spredt, for det er det intervallisten i dashbordet setter: `*/15 * * * *`, `0 * * * *`, `0 */6 * * *` eller `0 0 * * *`.

Rett etter en oppgradering til en versjon av OneUptime som sprer disse sjekkene, sjekkes hver monitor én gang til på tidspunktet den gamle tidsplanen hadde satt for den, og deretter i sitt eget minutt.

## Når telemetrimonitorer sjekker

Monitorer som leser telemetri, som logg-, målings-, sporings-, Kubernetes-, vert- og Docker-monitorer, sjekkes ikke alle i samme øyeblikk. Hver har sitt eget øyeblikk i intervallet sitt, beregnet ut fra monitorens ID: En monitor som sjekkes hvert minutt, kjører i samme sekund av hvert minutt, en som sjekkes hvert 5. minutt, i samme øyeblikk av hvert 5-minuttersintervall, og en som sjekkes hver time eller sjeldnere, innen de første 5 minuttene av timen eller dagen intervallet angir. Øyeblikket forblir det samme når OneUptime starter på nytt, og på hver server, så telemetrilageret leses litt om gangen gjennom minuttet i stedet for av alle monitorer på én gang.

Hver monitor beholder intervallet sitt: Sjekkene ligger nøyaktig like langt fra hverandre som før. Hver sjekk vurderer vinduet som slutter i dens øyeblikk, også når den kjører senere, for eksempel mens OneUptime har det travelt, eller når en sjekk som mislyktes, blir prøvd på nytt noen sekunder senere. Dermed dekker et vindu som er like langt som intervallet, nøyaktig tiden siden forrige sjekk: Ingen data vurderes to ganger, og ingen blir utelatt. Et vindu tar med starten sin, men ikke slutten, så data med et tidsstempel nøyaktig i øyeblikket der ett vindu slutter og det neste begynner, vurderes én gang, av den senere sjekken. Evalueringssammendraget for en sjekk, under **Vis sammendrag** i monitorens **Overvåkingslogger**, forteller hvilket vindu den vurderte, og det gjør også rotårsaken til en hendelse eller et varsel den åpner. Så lenge OneUptime er mer enn ett minutt på etterskudd med å lese telemetrien den har mottatt, slutter vinduet til en sjekk i stedet der OneUptime har lest fram til, så en sjekk aldri vurderer data som fortsatt venter på å bli lest. Hvis OneUptime kommer så langt på etterskudd at en monitors neste sjekk skal kjøre før den forrige har startet, kjører bare den forrige, for sitt eget vindu, og vinduet etter det sjekkes ikke.

Agenter og collectorer sender telemetri i porsjoner, så de siste sekundene av et vindu kommer inn etter at det er slutt. En sjekk venter på dem når den neste ikke leser dem på nytt, for eksempel med et vindu på 1 minutt som sjekkes hvert minutt: Den vurderer vinduet sitt 20 sekunder etter slutten, eller opptil ett minutt etter så lenge OneUptime fortsatt lagrer det den har mottatt. Med et lengre vindu, for eksempel ett på 5 minutter som sjekkes hvert minutt, vurderer en sjekk med en gang, og den neste teller med det som kommer for sent. Telemetri teller etter tiden den bærer, ikke etter når den kommer inn: Hvis din kommer mer enn 20 sekunder for sent, velg et lengre vindu. Sikkerhetshendelser teller fra de kommer inn, og det gjør også et krasj, en ANR eller et heng i en mobilapp, som ofte først sendes neste gang appen åpnes. Det som kommer inn mer enn en dag etter at det skjedde, telles ikke.

Det som flytter seg, er når i intervallet en sjekk kjører: opptil ett intervall senere og aldri mer enn 5 minutter senere. En hendelse eller et varsel kan åpnes opptil så mye senere enn om hver sjekk kjørte i starten av intervallet sitt, og noen ganger tidligere. Monitorens **Oversikt** viser når neste sjekk skal kjøre.

En ny monitor sjekkes noen sekunder etter at den er opprettet, for vinduet som slutter da, og deretter i sitt eget øyeblikk. Det samme gjelder en monitor som gikk glipp av sjekker mens den var slått av eller mens OneUptime var stoppet. Når du endrer intervallet til en monitor, flytter neste sjekk til det nye intervallet. Rett etter en oppgradering til en versjon av OneUptime som sprer sjekkene, sjekkes hver monitor én gang til på tidspunktet den gamle tidsplanen hadde satt for den, og deretter i sitt eget øyeblikk.

## Endre en monitors kriterier

:::steps
### Åpne kriteriesiden

Gå til **Monitorer** og åpne monitoren. Utvid **Konfigurasjon** i sidemenyen og klikk på **Kriterier**. Kortet **Kriterier** viser hvert kriterium, hva det kontrollerer og hva det gjør.

### Klikk på Rediger overvåkingskriterier

Redigeringsprogrammet viser hvert kriterium utvidet. Klikk på overskriften til et kriterium for å slå det sammen til én linje: navnet, hvor mange filtre det har og hva det gjør.

### Legg til, endre eller omorganiser kriterier

**Legg til kriterier** legger til ett nederst, utvidet og navngitt etter filteret. Dra et kriterium i håndtaket til venstre for å flytte det: det første samsvaret vinner, så sett det verste tilfellet først. **Slett kriterier** fjerner ett; en monitor beholder minst ett kriterium.

### Lagre kriteriene

Klikk på **Lagre endringer**. Neste kontroll vurderes etter de nye kriteriene. En åpen hendelse eller et åpent varsel som du slettet kriteriene til, løses når du lagrer, når den var satt til å løses av seg selv, for etterpå kan ingenting løse den: tidslinjen sier hvorfor.

### Test monitoren

På en monitor som sonder kontrollerer, klikker du på **Test monitor** på kortet: testen starter på en sonde som kontrollerer monitoren. Velg en annen under **Velg sonde** om du vil, og klikk så på **Kjør test**. **Resultat av monitortest** viser hva kontrollen fant. Det sier også hvilket kriterium svaret oppfyller og hva som ville fulgt: statusen, hendelsen eller varselet, og hvem som får beskjed.
:::

En manuell monitor har ingen kriterier: du setter statusen selv. Se [Oppdatere status](/docs/monitor/manual-monitor#oppdater-status).

## Monitorstatuser

En monitor har alltid en av prosjektets statuser. Et nytt prosjekt har tre, fra den friskeste til den verste:

| Status | Plass | Farge | Hva OneUptime gjør med den |
| --- | --- | --- | --- |
| **I drift** | 1 | Grønn | Nye monitorer starter i den, og den er en ny monitors **Standard monitorstatus**. Innebygd. |
| **Redusert** | 2 | Gul | Ingenting av seg selv: et av kriteriene dine flytter en monitor hit. |
| **Offline** | 3 | Rød | En ny monitors offline-kriterium flytter den hit, og OneUptime behandler en monitor med denne statusen som nede. Innebygd. |

Listen er en rekkefølge. Der monitorer vises sammen, vinner statusen som står lengst ned i listen: en monitorgruppe, en statussidegruppe og en statussides samlede status viser hver den verste statusen blant monitorene sine.

### Hvor en status teller

| Hvor | Hva statusen avgjør |
| --- | --- |
| Listen **Monitorer** | Hver monitors gjeldende status. **Ikke operativ** viser monitorene med enhver status unntatt den driftsklare, med et rødt tall ved siden av. Monitorer med overvåking slått av er utelatt: ingenting sjekker dem, og **Deaktivert** viser dem. **Deaktivert** ligger under **Alle monitorer** i sidemenyen, med et grått tall: å slå av overvåking er et valg, ikke en feil. Ved siden av **Ikke operativ**, under **Oppmerksomhet kreves**, viser **Sonder frakoblet** monitorene der alle de aktiverte sondene er frakoblet, og **Ingen sonde aktivert** monitorene som ingen aktivert sonde sjekker: sondene deres er alle deaktivert, eller de har ingen. |
| Statussider | Fargen på hver rad og tilgjengeligheten: bare statusene i sidens **Teller som nedetid** teller mot den. En ny statusside starter med alle statuser unntatt den driftsklare. Se [Velg hva siden viser](/docs/status-pages/index#å-velge-hva-som-vises-på-siden). |
| Monitorgrupper | Gruppens status: den verste blant monitorene i den. Se [Monitorgrupper](/docs/monitor/monitor-groups). |
| Nettverkslokasjoner | Helsen til lokasjonen monitoren er på, der statusen teller ved siden av nettverksenhetene. Se [Monitorer på en lokasjon](/docs/monitor/network-sites#monitorer-på-en-lokasjon). |
| SLO-er | Nedetiden et SLO teller, ut fra sin egen liste over statuser. Se [Hvilke statuser som teller som nedetid](/docs/slo/introduction#hvilke-statuser-som-teller-som-nedetid). |
| Avhengigheter | Om en overordnet monitor holder tilbake hendelser og varsler for monitorene som avhenger av den: som standard så lenge den har en offline-status. |

En status du legger til senere, kommer ikke med i listen **Teller som nedetid** på en eksisterende statusside: legg den til der selv.

### Legg til din egen status

:::steps
### Åpne Monitorstatus

Gå til **Monitorer → Innstillinger → Monitorstatus**. **Innstillinger** er sammenslått i sidemenyen: utvid den først. Kortet **Monitorstatuser** viser statusene fra den friskeste til den verste.

### Opprett statusen

Klikk på **Opprett Monitorstatus** og fyll ut **Navn**, **Beskrivelse** og **Farge**. Den nye statusen plasseres rett over offline-statusen, slik at et brudd fortsatt regnes som det verste.

### Sett den på plass

Dra statusen i håndtaket. En status lenger ned i listen regnes som verre enn alle statusene over den.

### Bruk den i et kriterium

En status gjør ingenting før et kriterium flytter monitorer til den. Velg den i **Endre monitorstatus til** på kriteriet som skal sette den.
:::

Den driftsklare statusen og offline-statusen er merket **Innebygd**: du kan gi dem nytt navn og endre fargen, men ikke slette dem. Gjennom API-et og Terraform kan du merke flere statuser som driftsklare eller offline, og et prosjekt beholder alltid minst én av hver. På OneUptime Cloud krever det Growth-planen å opprette eller endre en status. Å administrere statuser krever rollen Prosjekteier, Prosjektadministrator eller Monitoradministrator, eller en egendefinert rolle med tilsvarende tillatelse for monitorstatuser.

### Statustidslinjen

Hver statusendring lagres på monitorens **Statustidslinje**: når den startet, hvor lenge den varte, og **Vis årsak** for kriteriet som satte den. **Opprett Statushendelse for monitor** legger til en status manuelt. En status som allerede var over da den ble lagt til, hører bare til historikken: monitorens eiere får ikke beskjed om at den har den statusen. På en monitor som sonder kontrollerer, setter neste kontroll som samsvarer med et kriterium med en status den statusen igjen.

En statusendring varsler monitorens eiere bare hvis de har slått på **Monitorstatus endret** i varslingsinnstillingene sine: den er slått av fra start. Se [Hva som er slått på for et nytt medlem](/docs/notifications/notification-settings#hva-som-er-slått-på-for-et-nytt-medlem).

## Arkivere en monitorstatus

Arkiver en status som teamet ditt ikke lenger skal bruke, i stedet for å slette den. Arkivering endrer ingen monitor: En monitor i statusen blir i den til statusen endres, og statustidslinjen viser den fortsatt.

- **Arkiver** ligger i radens meny **⋯**. Den spør først og viser monitorkriteriene, malene og statussidene som er satt opp til å bruke statusen: De fortsetter å bruke den til du endrer dem.
- **Ingen kan velge den igjen.** Et kriterium, en monitors statusmeny, monitorstatusen til en hendelse eller en vedlikeholdshendelse og en statussides nedetidsstatuser utelater den. API-et, Terraform og MCP avviser den.
- **Arkiverte statuser vises for seg**, i den sammenslåtte delen **Arkiverte monitorstatuser** under tabellen. **Fjern fra arkivet** setter en tilbake slik den var.
- **De innebygde statusene kan ikke arkiveres.** Nye monitorer starter i driftsstatusen, og OneUptime regner en monitor i offline-statusen som nede. Deres **Arkiver** er låst, med begrunnelsen.

## Feilsøking

:::details Nettstedet er nede, men monitoren forblir I drift
Et kriterium høyere opp i listen samsvarte først. Åpne **Konfigurasjon → Kriterier** og sjekk rekkefølgen: det friske kriteriet kommer sist. Sjekk også at offline-kriteriet har **Aktiver disse kriteriene** slått på, og at handlingen **Når filtre samsvarer, endre monitorstatus.** er slått på med en valgt status.
:::

:::details Ingen hendelse ble åpnet da monitoren gikk ned
Sjekk kriteriet som samsvarte: **Når filtre samsvarer, erklær en hendelse.** må være slått på. En hendelse erklæres ikke så lenge det samme kriteriets hendelse fortsatt er åpen, så lenge en overordnet monitor i **Avhenger av monitorer** er nede, eller så lenge monitoren er i planlagt vedlikehold. Kortet **Monitor-sammendrag** på monitorens **Oversikt** forteller hvilken det var.

Et kriterium over det som ikke endrer noen status, for eksempel et varsel om trege svar, kan samsvare først: det oppretter varselet sitt, kriteriet under det setter statusen og erklærer hendelsen sin bare ved en kontroll der det er det første samsvaret. Dra kriteriene som endrer statusen, over dem som bare varsler.
:::

:::details Monitoren gikk tilbake til standardstatusen mens et varsel forble åpent
Kriteriet til varselet endrer ingen status, så det holder ikke monitoren i statusen en tidligere kontroll satte. Det første kriteriet som samsvarer og endrer statusen, setter den, og når ingen gjør det, går monitoren til sin **Standard monitorstatus**. For å beholde en status så lenge et problem varer, gir du kriteriet som setter den, en egen gjenopprettingsbetingelse: se [Når et kriterium gjenopprettes](#når-et-kriterium-gjenopprettes).
:::

:::details Hendelsen forblir åpen etter at monitoren har kommet seg
Åpne kriteriet til hendelsen og utvid **Flere felt** i hendelsen: **Løs hendelse automatisk** må være slått på. Sletter du kriteriet til en hendelse, eller synkroniserer en mal som ikke lenger har det, løses hendelsen når den var satt til å løses av seg selv, og det samme skjer når du tar hendelsen ut av et kriterium du beholder, gjennom API-et, Terraform eller en mals synkronisering. En som ble stående åpen etter en slik endring i en tidligere versjon av OneUptime, eller som skal løses manuelt, løser du selv.
:::

:::details Slett-knappen for Offline er låst
**I drift** og **Offline** er innebygde: OneUptime flytter monitorer til dem, så de kan få nytt navn, men ikke slettes. Slett i stedet en av dine egne statuser, eller gi den innebygde et nytt navn.
:::

## Neste trinn

:::cards
- [Opprett en monitor](/docs/monitor/create-monitor): De tre trinnene for en ny monitor.
- [Hendelse- og varslingsmaler](/docs/monitor/incident-alert-templating): Sett verdier fra kontrollen inn i titler og beskrivelser.
- [Monitorgrupper](/docs/monitor/monitor-groups): Samle flere monitorer i én status.
- [Hendelser – Oversikt](/docs/incidents/index): Hva som skjer etter at et kriterium har erklært en hendelse.
:::
