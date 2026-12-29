# Opprett en monitor

En monitor sjekker noe du drifter, som et nettsted, et API, en vert eller en Kubernetes-klynge, og gir deg beskjed når det slutter å virke. **Opprett monitor** spør først hva som skal overvåkes, så hva som skal sjekkes, og deretter hvor ofte. Alt unntatt typen, navnet og hva som skal sjekkes, starter med standardverdier som passer for de fleste monitorer.

For et nettsted eller API fører et veiledet oppsett deg i stedet fra adressen til et testoppkall: Klikk på **Veiledet oppsett** på den tomme listen **Monitorer** eller under **Slik fungerer det**. **Opprett monitor** tilbyr det også, så snart du velger **Nettsted** eller **API**. Se [Få beskjed når nettstedet eller API-et ditt går ned](/docs/guides/website-down).

> [!NOTE]
> For å opprette en monitor trenger du rollen Prosjekteier, Prosjektadministrator, Prosjektmedlem, Monitoradministrator eller Monitormedlem, eller en egendefinert rolle med tillatelsen Create Monitor.

## Hva som skal overvåkes

Første trinn spør hva som skal overvåkes, hvor det er, og hva monitoren skal hete.

:::steps
### Åpne Opprett monitor

Gå til **Monitorer**, og klikk på **Opprett monitor**. Skjemaet åpner på første trinn, **Hva som skal overvåkes**.

### Velg monitortypen

Det første spørsmålet er **Monitortype**: hva vil du overvåke?

- De seks typene folk oppretter oftest, kommer først: **Nettsted**, **API**, **Ping**, **Port**, **SSL-sertifikat** og **Innkommende forespørsel**, for heartbeats fra cron-jobber og webhooks.
- **Flere monitortyper** viser alle andre typer under kategorien sin, som **Infrastruktur** (Kubernetes, Docker, vert) og **Telemetri** (logger, målinger, spor). **Manuell**, en monitor der du selv setter statusen, og **Sondestatus**, som gir beskjed når en sonde mister forbindelsen, ligger under **Annet**.
- Eller skriv i søkefeltet. Det kjenner ordene du allerede bruker, som `k8s`, `postgres`, `heartbeat` eller `tls`, og **Enter** velger det første treffet.

Den valgte typen krymper til én linje. Klikk på **Endre** for å velge en annen; trykk på **Escape** mens du velger for å beholde typen du hadde.

### Angi hvor det er

En type der sjekken gjelder én adresse, ber om den rett etter typen: **Nettsted-URL** for et nettsted eller et SSL-sertifikat, **API-URL** for et API, verten eller IP-adressen som skal pinges, en vert og dens **Port**, eller en NTP-server. Feltet viser et eksempel. Under adressen til et nettsted eller et API viser **Omgå cacher ved hver sjekk** hvordan du setter inn en verdi som endres ved hver sjekk. Andre typer spør på neste trinn hvor det skal ses, som domenet til en DNS-monitor eller tilkoblingen til en database.

### Gi monitoren et navn

Fyll ut **Navn**. Etter en adresse fylles det ut av seg selv, for eksempel med `example.com`, til du skriver ditt eget. Det brukes i varsler og i titlene på hendelser. **Beskrivelse** og **Etiketter** er valgfrie og venter under **Flere felt**. I et prosjekt som bruker Nettverk, er **Nettverkslokasjon** der også: den sier hvor monitoren er, og [lokasjonens helse teller den med](/docs/monitor/network-sites#monitorer-på-en-lokasjon).

En **Manuell**-monitor trenger ikke noe mer, så **Opprett monitor** ligger på dette trinnet. For alle andre typer klikker du på **Neste**.
:::

## Kriterier

Andre trinn spør hva som skal sjekkes, og avgjør hva som regnes som et problem.

:::steps
### Angi hva som skal sjekkes

Dette trinnet åpner på resten av det sjekken leser. En monitor for én adresse viser den under **Monitor-mål**, med det den ellers trenger, som forespørselsmetoden til et API; andre typer ber her om et domene, en spørring, en klynge eller et loggfilter. Innstillinger de fleste monitorer aldri endrer, som tidsavbrudd og nye forsøk, er brettet sammen under **Flere felt**.

For en monitor som sonder sjekker, kjører **Test monitor** sjekken én gang før du lagrer, på en sonde som sjekker monitoren: klikk på **Kjør test**, eller velg først en annen sonde under **Velg sonde**. **Resultat av monitortest** sier hvilket kriterium svaret oppfyller og hva som ville fulgt (statusen, hendelsen eller varselet og hvem som får beskjed), og viser så hva sonden fant.

### Gå gjennom kriteriene

Nedenfor avgjør **Kriterier** når monitoren endrer status, erklærer en hendelse eller oppretter et varsel. En ny monitor starter med kriterier som passer for de fleste monitorer, hvert brettet sammen til én linje som sier hva det sjekker og hva det gjør. En ny nettstedsmonitor blir for eksempel merket som offline og erklærer en hendelse når nettstedet ikke svarer eller svarer med en feilstatuskode.

Klikk på et kriterium for å åpne og endre det. **Legg til kriterier** legger til ett, åpent og klart til å fylles ut. For å endre rekkefølgen drar du et kriterium i håndtaket til venstre for det.

En logg-, trase-, unntaks- eller målingsmonitor spør i stedet hva den skal fortelle deg om, og setter opp én regel med vanlige ord: hva du skal følge med på, **Når det skal varsles** og **Hva som skjer**, med et diagram over hva regelen ville ha fanget. Se [Logg-monitor](/docs/monitor/logs-monitor#opprett-en-loggmonitor).

### Gå til neste trinn

Klikk på **Neste**. Ingenting på dette trinnet merkes som manglende før du klikker på **Neste**.
:::

### Slik evalueres kriterier

Resultatet av hver sjekk går gjennom kriteriene fra topp til bunn, og det første som samsvarer, avgjør hva som skjer. Det kriteriet kan endre monitorens status, erklære en hendelse, opprette et varsel eller en hvilken som helst kombinasjon av de tre. Et som ikke endrer noen status, avgjør ingen: det første kriteriet under det som samsvarer og endrer statusen, setter den. Når ingenting samsvarer, viser monitoren sin **Standard monitorstatus**, som settes under **Flere felt** under kriteriene (**I drift**, med mindre du velger en annen).

```mermaid title="Fra en sjekk til en status, en hendelse eller et varsel"
flowchart TB
    check["Resultatet av en sjekk"] --> criteria{"Første kriterium<br/>som samsvarer"}
    criteria -->|"Ingen samsvarer"| fallback["Standard overvåkingsstatus"]
    criteria -->|"Ett samsvarer"| actions
    subgraph actions["Hva det kriteriet gjør"]
        direction LR
        status["Endre statusen"]
        incident["Erklære<br/>en hendelse"]
        alert["Opprette<br/>et varsel"]
    end
```

Hendelser og varsler som er satt til å løses automatisk, slik standardkriterienes er, løser seg selv så snart kriteriet deres ikke lenger samsvarer. En monitor som sjekkes av mer enn én sonde, endres bare når sondene er enige: som standard må hver sonde som er slått på og tilkoblet, komme til samme resultat. For å kreve færre setter du **Sondeenighet** på monitorens side **Konfigurasjon → Sonder og intervall**. Alt et kriterium kan inneholde, og statusene en monitor kan vise, finner du i [Kriterier og statuser](/docs/monitor/criteria-and-statuses).

## Sonder og intervall

Monitorer som sonder sjekker, avsluttes med dette trinnet: Nettsted, API, Ping, IP, Port, SSL-sertifikat, DNS, DNSSEC, NTP, Domene, SQL-spørring, Databasehelse, Syntetisk monitor, Egendefinert JavaScript-kode og Ekstern statusside. **Sonder** er maskinene som kjører sjekkene, og prosjektets standardsonder er valgt fra start. **Overvåkingsintervall** starter på **Hvert 5. minutt**.

:::steps
### Velg sondene

Behold de valgte **Sonder**, eller velg andre. En monitor uten sonder blir aldri sjekket. For å sjekke noe på et privat nettverk kjører du en [egendefinert sonde](/docs/probe/custom-probe) i det nettverket og velger den her.

### Velg hvor ofte det skal sjekkes

Velg et **Overvåkingsintervall**, fra **Hvert minutt** til **Hver uke**. Monitorer av typen Syntetisk monitor, Egendefinert JavaScript-kode og SSL-sertifikat får tilbud om intervaller på 5 minutter eller mer. En sonde gir hver sjekk 90 % av intervallet: et mislykket forsøk prøves bare på nytt når det er tid igjen til et like langt, og et forsøk i en sjekk av typen Nettsted, API, Ping, IP, Port eller SSL-sertifikat får bare tiden som er igjen når tidsavbruddet er lengre. En sonde sjekker aldri en monitor to ganger samtidig: når en sjekk varer lenger enn intervallet, starter den neste så snart den er ferdig. Hver monitor sjekkes i sitt eget minutt av intervallet sitt, så en sonde ikke har alle å sjekke på én gang: se [Når sonder sjekker](/docs/monitor/criteria-and-statuses#når-sonder-sjekker).

### Opprett monitoren

Klikk på **Opprett monitor**. Siden til den nye monitoren åpner. Slack og Microsoft Teams får vite om monitoren når eierne og etikettene dens er på plass, slik at en varslingsregel som spør hvem som eier en monitor, eller hvilke etiketter den har, publiserer opprettelsesmeldingen dens, og den første statusen kommer etter den meldingen. For å endre sondene eller intervallet senere åpner du **Konfigurasjon → Sonder og intervall** på den siden.
:::

Alle andre typer unntatt Manual opprettes fra trinnet **Kriterier**.

## Start fra en mal eller en lenke

En monitormal, og lenkene som oppretter en monitor andre steder i OneUptime (på et målingsdiagram, en nettverksenhet eller en deteksjonsregel), åpner **Opprett monitor** med typen valgt og resten fylt ut. Klikk på **Endre** for å velge en annen type. Skjemaet til en mal bruker den samme typevelgeren: se [Monitormaler](/docs/monitor/monitor-templates).

For å lage en monitor maken til en du har, klikker du på **Dupliser** i menyen på raden dens under **Monitorer**, eller på **Dupliser Monitor** på siden **Innstillinger** til monitoren. Kopien har originalens innstillinger, avhengigheter og sonder, hver av dem på eller av som der. Den starter med overvåkingen slått av, så den ikke varsler to ganger om det samme problemet. Eiere og koblingen til en mal blir hos originalen, og det gjør også tilgangen til [monitorhemmeligheter](/docs/monitor/monitor-secrets): velg også kopien på hver hemmelighet som sjekkene dens bruker.

Hver monitortype har sin egen side med innstillingene sine, standardkriteriene og eksempler. Gode steder å gå videre:

:::cards
- [Nettsted-monitor](/docs/monitor/website-monitor): Sjekk at en side lastes, og hva den svarer.
- [API-monitor](/docs/monitor/api-monitor): Kall et endepunkt med en metode, hoder og en brødtekst.
- [Kriterier og statuser](/docs/monitor/criteria-and-statuses): Hva som setter statusen til hver monitor.
- [Monitormaler](/docs/monitor/monitor-templates): Opprett mange monitorer fra én konfigurasjon, og hold dem like.
- [Monitorgrupper](/docs/monitor/monitor-groups): Samle flere monitorer i én status.
- [Hendelser](/docs/incidents/index): Hva som skjer etter at en monitor har erklært en hendelse.
:::
