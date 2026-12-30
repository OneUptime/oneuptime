# Monitor for nettverksenhet

Overvåk svitsjer, rutere, brannmurer, tilgangspunkter, PDU-er, kameraer og skrivere: alt som har en adresse på nettverket ditt, enten det snakker SNMP eller ikke.

Legg til en enhet med adressen og en sonde, så pinger sonden den etter en tidsplan: enheten får statusen oppe eller nede, en plass på nettverkskartet og en stemme i lokasjonens helse. Gi den SNMP-påloggingsinformasjon, så gjør den samme sonden også et SNMP-walk av den: grensesnitt og optikken i dem, maskinvareinventar, LLDP- og CDP-naboer og helse-OID-er. Legg til en monitor, eller en varslingspolicy for en hel flåte, så oppretter pollingene og trapene dens hendelser og varsler.

:::cards
- [Legg til en enhet](#legg-til-en-nettverksenhet): Adressen og en sonde, på én side.
- [Finn et nettverk](#finn-enheter-med-en-nettverksskanning): Skann et adresseområde og importer det som svarer.
- [Les enheter via SNMP](#snmp-påloggingsinformasjon-og-påloggingsprofiler): Grensesnitt, optikk, inventar og helse.
- [Få varsler](#varsling): En monitor for én enhet, en policy for en flåte.
- [Se kartet](#nettverkstopologi): Naboer tegnet live, eksportert som PDF.
- [Løs et problem](#feilsøking): Enheter som venter, walks som feiler, traps som ikke kommer frem.
:::

## Slik fungerer det

```mermaid title="Slik holdes en nettverksenhet under oppsikt"
flowchart TB
    Probe["Sonde på<br/>enhetens nettverk"]
    Device["Nettverksenhet"]
    Data["Status, målinger,<br/>grensesnitt, kart"]
    Monitor["Nettverksenhetsmonitor"]
    Policy["Varslingspolicy"]
    Incident["Hendelse eller varsel"]
    Probe -->|"Ping, hver<br/>polling"| Device
    Probe -->|"SNMP-walk,<br/>med pålogging"| Device
    Device -->|"SNMP-traps"| Probe
    Device --> Data
    Data --> Monitor
    Policy --->|"Oppretter og vedlikeholder"| Monitor
    Monitor -->|"Kriterium oppfylt"| Incident
```

Enheten og monitoren gjør forskjellige jobber:

| Del | Hva den gjør | Når du trenger den |
| --- | --- | --- |
| Enheten | Sonden poller den etter enhetens egen tidsplan. Hver polling registrerer tilgjengelighet, pingens svartid og pakketap; en polling med SNMP-påloggingsinformasjon leser også enhetens identitet, grensesnitt, naboer og helse-OID-er. | Alltid: enheten er det du legger til. |
| En monitor | Vurderer kriterier mot hvert pollingresultat og hver trap fra enheten, og oppretter hendelser og varsler. | Bare for hendelser og varsler. Status, inventar, diagrammer og kartet trenger ingen monitor. |

## Før du begynner

- **En sonde som kan nå enheten.** Sonden pinger og walker enheten fra sitt eget nettverk, så en enhet på en privat adresse trenger en [egendefinert sonde](/docs/probe/custom-probe) inne i det nettverket: en sonde på det offentlige internett kan ikke nå den.
- **SNMP, for mer enn ping.** Valgfritt. En v1- eller v2c-community string, eller en SNMPv3-bruker, satt opp på enheten, med UDP 161 åpen fra sonden. Uten det blir enheten bare pinget.
- **Traps, syslog og flyter.** Valgfritt. Sonden tar imot SNMP-traps på UDP 162, syslog på UDP og TCP 5140, og flytposter på UDP 2055, 4739 og 6343, så åpne dem fra enhetene dine til sonden.

## Nettverksoversikten

**Nettverk → Oversikt** er der Nettverk-området åpner, og den starter med svaret: én setning som sier om nettverket ditt er friskt og, når det ikke er det, hva som er galt, de verste nyhetene først.

| Hva den sier | Når |
| --- | --- |
| **3 enheter er nede** | En enhets sonde eller monitor når den ikke. |
| **2 lokasjoner trenger oppmerksomhet** | Alle enheter svarer, men en lokasjons helse er ikke i drift. |
| **5 grensesnitt er nede** | Alle enheter svarer, men porter er mørke. |
| **2 enheter rapporterer ikke detaljene sine** | De svarer på ping, men SNMP-walket deres feiler, så grensesnittene og helsen deres blir ikke oppdatert: som regel påloggingsinformasjonen. |
| **Venter på første sjekk** | Det er lagt til enheter, og sonden deres har ikke sjekket dem ennå. |
| **Alle 40 enhetene er oppe** | Alle enheter svarer. Enheter som fortsatt venter på sin første sjekk, telles på en egen linje. |

Under den sier én linje om noe oppretter en hendelse når en enhet går ned: hvor mange [varslingspolicyer](#varslingspolicyer) som er slått på, eller en lenke **Sett opp varsler** når det ikke finnes noen. Knappene **Legg til enhet** og **Discover Devices** ved siden av åpner de skjemaene, og flisene og listene under gir detaljene: enheter og lokasjoner som trenger oppmerksomhet, flåten per produsent og nylige skanninger.

Før noe er lagt til, leder oversikten deg i stedet gjennom tre trinn. **Sett en sonde på nettverket ditt**: en sonde pinger og går gjennom enhetene dine fra innsiden av nettverket deres, så **Legg til en sonde** gir en sonde navn, viser kommandoen som starter den, og følger med når den kobler til. **Legg til enhetene dine**: **Finn enheter** skanner et adresseområde slik at du kan velge hva du vil legge til, best for et helt nettverk eller en ny lokasjon, og **Legg til én enhet** legger til én etter IP-adresse eller vertsnavn. **Få beskjed når en enhet går ned**: **Sett opp varsler** åpner [varslingspolicyene](#varslingspolicyer), der den anbefalte policyen er ett klikk unna. På OneUptime Cloud krever det Growth-abonnementet å [legge til en sonde](/docs/probe/custom-probe): under det sier trinnet fra og lenker i stedet til faktureringsinnstillingene dine, og OneUptimes egne sonder på internett kan fortsatt sjekke enheter med en offentlig adresse.

Nettverk-menyen holder det du åpner hver dag synlig: **Oversikt**, **Enheter**, **Lokasjoner**, **Kart**, **Trafikk**, **Hendelser** og **Oppdagelse**. Resten er foldet inn i seksjoner, og en seksjon folder seg ut av seg selv på hver av sidene sine:

| Seksjon | Sider |
| --- | --- |
| **Topologi** | **Enhetstopologi**, **Oppdagede enheter**, **Latensmatrise**, **Lokasjonslenker**, **Enhetslenker** |
| **Regler** | **Regler for automatisk import**, **Regler for lokasjonstildeling**, **Navneregler**, **Eierregler**, **Etikettregler**, **Lenkeregler**, **Revisjonslogger** |
| **Innstillinger** | **Varslingspolicyer**, **SNMP-påloggingsinformasjon**, **Enhetsroller**, **Lokasjonstyper**, **Adressenavn**, **Maler for OID-innsamling** |
| **Avansert** | **SNMP-walk**, **Arkiverte enheter** |

## Legg til en nettverksenhet

:::steps
### Åpne listen over enheter
Gå til **Nettverk → Enheter** og klikk på **Legg til enhet**. **Legg til enhet** på Nettverk-**Oversikt** åpner det samme skjemaet.

### Skriv enhetens adresse
Skriv IP-adressen eller vertsnavnet i **Vertsnavn**. La **Navn** stå tomt for å gi enheten navn etter vertsnavnet.

### Kontroller lokasjonen og sonden
Velg den **Lokasjon** enheten står på, hvis du bruker lokasjoner. **Sonde** fyller seg selv ut med lokasjonens standardsonde, eller med prosjektets eneste egendefinerte sonde; sørg for at det er en sonde som kan nå enheten.

### Legg til enheten
Klikk på **Legg til enhet**. Innen et par minutter pinger sonden enheten, og statusen blir **Oppe** eller **Nede**. Med SNMP-påloggingsinformasjon fylles også enhetens oversikt ut med identiteten, grensesnittene og helsen etter det første vellykkede walket.
:::

Skjemaet er én side — vertsnavnet, et navn, lokasjonen og sonden — med **SNMP** og **Flere felt** foldet sammen under. Det spør ikke om hvordan enheten overvåkes: hver enhet du legger til, polles av sonden sin, og [overstyringen med bundet monitor](#overstyringen-med-bundet-monitor) ligger på enhetens side **Innstillinger** for de få enhetene som trenger den.

En enhets detaljer — navn, beskrivelse, rolle, lokasjon, etiketter og adresser — redigeres etterpå ett sted: kortet **Device Settings** på siden **Innstillinger**. Kortet **Enhetsdetaljer** på oversikten viser dem, med en lenke **Rediger i Innstillinger**.

### Enheten

| Felt | Beskrivelse | Påkrevd |
| --- | --- | --- |
| Vertsnavn | IP-adressen eller vertsnavnet sonden pinger, og walker via SNMP når enheten har påloggingsinformasjon. | Ja |
| Navn | Et lettlest navn, for eksempel core-switch-01. La det stå tomt, så får enheten navn etter vertsnavnet. API-et gjør det samme: en enhet som opprettes uten navn, får navn etter vertsnavnet. | Nei |
| Site | Den [nettverkslokasjonen](/docs/monitor/network-sites) enheten står på. Lokasjonens helse oppsummeres fra enhetene og monitorene dens, og en lokasjon med en standardsonde fyller ut sonden nedenfor. | Nei |
| Sonde | Sonden som pinger denne enheten, walker den via SNMP når den har påloggingsinformasjon, og tar imot traps, syslog og [flytposter](/docs/monitor/network-traffic) fra den. Den må nå enheten direkte: en sonde på det offentlige internett kan ikke nå en privat adresse. | Ja |

**Sonde** fyller seg selv ut der den kan: et prosjekt med nøyaktig én egendefinert sonde starter med den, og når du velger en lokasjon, erstattes den med [lokasjonens standardsonde](/docs/monitor/network-sites#standardverdier-for-overvåking). Den overskriver aldri en sonde du har valgt selv. Sett en standardsonde på lokasjonene dine, så kan en enhet legges til med bare adressen. Et prosjekt uten egen sonde får beskjed om det under feltet: **Legg til en sonde** ved siden av åpner oversiktens dialog i en ny fane, så skjemaet blir som du forlot det, og prosjektets egne sonder står først i listen under **Dine sonder**.

### Flere felt (foldet sammen)

| Felt | Beskrivelse | Påkrevd |
| --- | --- | --- |
| Beskrivelse | Fritekst. | Nei |
| Device Role | Kjernesvitsj, aksessvitsj, brannmur og så videre. Bestemmer enhetens nivå på kartet, formen og ikonet kartet tegner den med, og avgrenser varslingspolicyer. | Nei |
| MAC-adresse | Enhetens egen MAC. Kartet bruker den til å plassere en enhet som verken snakker LLDP eller CDP, på svitsjporten som lærte den; se [Enheter med bare ping og svitsjporten deres](#enheter-med-bare-ping-og-svitsjporten-deres). Læres som regel inn for deg fra en ruters ARP-tabell. | Nei |
| Opprett også en Ping-monitor for hendelser | Sonden pinger allerede enheten og gir den en status; en Ping-monitor er det som gjør mislykkede ping til en hendelse. Kryss av, så opprettes en på vertsnavnet, bundet til enheten, når du lagrer. Den teller mot abonnementet ditt, og hendelsene dens er slått av til du slår dem på fra monitorens side. | Nei |

Når du krysser av for Ping-monitoren, vises **Ping from probes**, monitorens egne sonder. De må nå enhetens nettverk; la feltet stå tomt for å bruke prosjektets standardsonder. Bruk heller [varslingspolicyer](#varslingspolicyer) for å varsle om mange enheter samtidig.

### SNMP (foldet sammen, valgfritt)

La den være foldet sammen, så blir enheten bare pinget: den sammenfoldede seksjonen sier det i én setning. Enheten får fortsatt en status fra sin første polling og står fortsatt på lokasjonen og på kartet, men har ingen grensesnitt, inventar eller helse-OID-er før den har påloggingsinformasjon. Fold ut seksjonen for å skrive en community string eller en v3-bruker, eller for å velge en lagret påloggingsprofil.

:::tabs
@tab SNMP v1 / v2c
| Felt | Beskrivelse | Påkrevd |
| --- | --- | --- |
| SNMP-versjon | V1, V2c eller V3. | Ja, starter på V2c |
| SNMP Community String | v1- eller v2c-community string, for eksempel `public`. | Nei: tom betyr bare ping |
| SNMP Port | UDP-porten agenten lytter på. Står den på 161, gjelder porten til påloggingsprofilen enheten bruker. | Nei, 161 som standard |
| SNMP Credential Profile | Et lagret sett med påloggingsinformasjon som brukes i stedet for å skrive påloggingsinformasjon her. | Nei |
@tab SNMPv3
| Felt | Beskrivelse | Påkrevd |
| --- | --- | --- |
| SNMP v3 Security Level | No Auth, No Priv; Auth, No Priv; eller Auth, Priv. | Ja |
| SNMP v3 Username | Sikkerhetsnavnet (brukeren) som er satt opp på enheten. | Ja: tom betyr bare ping |
| SNMP v3 Authentication Protocol | MD5, SHA, SHA-256 eller SHA-512. | Med autentisering |
| SNMP v3 Authentication Key | Passordfrasen for autentisering. | Med autentisering |
| SNMP v3 Privacy Protocol | DES, AES eller AES-256. | Med personvern |
| SNMP v3 Privacy Key | Passordfrasen for personvern (kryptering). | Med personvern |
| SNMP v3 Context | Bare for en agent som svarer for flere enheter på én adresse, hver i sin egen kontekst: `VF:128` for en logisk Brocade-svitsj. | Nei |
:::

Påloggingsinformasjon som er skrevet på enheten, vinner over en påloggingsprofil som er valgt ved siden av, og enhetens lokasjon kan også ha en standardprofil. Påloggingsinformasjon i en profil er kryptert i hvile. Påloggingsinformasjon som er skrevet på en enhet, er også kryptert i hvile og beskyttet av de samme lesetillatelsene.

## Endre mange enheter samtidig

En discovery-skanning av en kundes nettverk henter inn dusinvis av enheter som hører til én lokasjon, deler én rolle og kommer fra én produsent. Du åpner dem ikke én om gangen: merk dem i listen **Enheter**, ved å krysse av rader eller merke alle enhetene filtrene treffer, og åpne **Massehandlinger**.

| Handling | Hva den gjør |
| --- | --- |
| **Angi lokasjon** / **Fjern lokasjon** | Flytter hver merkede enhet til lokasjonen du velger, der den teller med i lokasjonens helse; en enhet uten egen sonde tar lokasjonens standardsonde. **Fjern lokasjon** tar dem ut av lokasjonene sine. En enhet som en lokasjonstildelingsregel treffer, går tilbake til regelens lokasjon ved neste polling, så for enheter som discovery fortsetter å finne, legger du heller til en regel under **Nettverk → Regler → Regler for lokasjonstildeling**; dialogen **Angi lokasjon** lenker dit. |
| **Angi enhetsrolle** / **Fjern enhetsrolle** | Gir hver merkede enhet én rolle, som de tjue svitsjene som alle er "Access Switch". Rollene er prosjektets egne, under **Nettverk → Innstillinger → Enhetsroller**, som dialogen lenker til. **Fjern enhetsrolle** utleder hver enhets rolle fra SNMP-identiteten igjen. |
| **Opprett monitorer** | Gir hver merkede enhet en monitor fra malen du velger, slik en import gjør: monitoren fra en nettverksenhetsmal leser enhetens spørringer, og monitoren fra en Ping-, IP-, Port- eller NTP-mal sjekker enhetens egen adresse. En enhet som allerede har en monitor fra den malen, eller en av samme type som sjekker det samme, beholder den og får ikke en til. |
| **Bruk produsentmal** | Legger til en [produsentmals](#produsentenes-helsemaler) helse-OID-er og SNMP-tabeller på hver merkede enhet. **Match hver enhets produsent**, dialogens første valg, velger hver enhets egen mal ut fra det SNMP-walket rapporterer, så et blandet utvalg får riktig mal overalt; eller velg én mal for alle. |

Hver handling er én dialog og én lagring for hele utvalget, og hver enhet går gjennom de samme kontrollene som en redigering på sin egen side Innstillinger: tillatelser, rollens etikett- og eieromfang og grensene for hva en enhet kan samle inn.

**Bruk produsentmal** viser hva den skal gjøre før den gjør noe: hvor mange enheter som får hvilken mal, og hvor mange den lar være og hvorfor. Den legger til det hver enhet allerede samler inn og fjerner ingenting, og en enhet som allerede har alt i malen, skrives ikke på nytt. Den lar være en enhet med bundet monitor (ingenting poller den), en enhet som er knyttet til en [OID Collection Template](#maler-for-oid-innsamling) (malen bestemmer hva den samler inn, så legg til produsentens OID-er der) og, ved matching, en enhet som ikke er walket via SNMP ennå, eller hvis produsent ikke har noen mal.

**Opprett monitorer** kjører på serveren, opptil 5 000 enheter om gangen, og den stopper ikke når du lukker dialogen. Dialogen teller monitorene etter hvert som hver av dem opprettes, allerede finnes eller feiler, og **Stopp** stopper kjøringen etter enheten som er i ferd med å få monitoren sin. **Prøv på nytt** prøver bare enhetene som feilet, på nytt, og å kjøre den igjen på de samme enhetene oppretter ingenting to ganger. En enhet som får statusen sin fra en monitor som er bundet til den, får ingen nettverksenhetsmonitor, fordi ingenting poller den. Hver monitor teller mot abonnementet ditt: et abonnement uten plass igjen nekter å starte, og når det fylles opp underveis, vises de gjenværende enhetene blant dem som ikke fikk tildelt noen monitor, med årsaken, så de kan prøves på nytt når det er plass.

Når en handling er ferdig, viser den hvor mange enheter som ble endret, hvilke som feilet og hvorfor — en enhet rollen din ikke kan redigere, en liste over grensen — og hvilke den ikke endret og hvorfor: en enhet som allerede var på den lokasjonen eller hadde den rollen, eller en som produsentmalen lar være.

De andre massehandlingene beskrives der de hører hjemme: **Set OID Collection Template** under [OID Collection Templates](#maler-for-oid-innsamling), **SNMP-walk** under [Walk av mange enheter samtidig](#walk-av-mange-enheter-samtidig), **Set SNMP Credential Profile**, **Switch to Probe Polling** og **Create Ping Monitors** under [Samlet](#samlet), og **Shorten Names to Hostname** under [Slik får oppdagede enheter navn](#slik-får-oppdagede-enheter-navn).

## Hva en polling faktisk gjør

Hver polling av en sondepollet enhet er et ping. Når enheten har brukbar SNMP-påloggingsinformasjon, kjører sonden også et fullt SNMP-walk. De to kjører side om side, og walket venter aldri på pinget, så SNMP-utstyr bak en ACL som forkaster ICMP, rapporterer likevel **Oppe**.

Sonden pinger IPv4-enhetene der pollingene starter samtidig, fra én `fping`-prosess, med de to ekkoene med et sekunds mellomrom som `ping` ville sendt hver av dem. En enhet som ikke svarer på noen av dem, pinges én gang til med operativsystemets `ping`, som rapporterer hvorfor. Enheter angitt med et vertsnavn eller en IPv6-adresse, og alle enheter på en sonde uten `fping`, pinges med `ping`, noe som koster sonden mer CPU.

En sonde som ikke kan sende ping, kobler i stedet til TCP-port `80` på enheten. En enhet som godtar eller avviser tilkoblingen, er **Oppe**, og en som har svart der før og nå er taus, er **Nede**. Tausheten til en enhet som aldri har svart der, sier ingenting, for ingen har pinget den: med SNMP-påloggingsinformasjon avgjør walket alene, og uten den beholder enheten statusen den hadde, monitorene dens vurderes ikke, og etter 15 minutter får eierne beskjed. Tur-retur-tid og pakketap måles ikke uten ping. Se [Hva en sonde trenger for å pinge](/docs/probe/custom-probe#hva-en-sonde-trenger-for-å-pinge).

| Resultat | Enhet med bare ping | Enhet med SNMP-påloggingsinformasjon |
| --- | --- | --- |
| Status (Up eller Down) | Fra pinget | Fra pinget eller walket: det holder at én av dem svarer |
| Pingens svartid og pakketap | Registrert som enhetsmålinger | Registrert som enhetsmålinger |
| SNMP-svartid | — | Walkets tid, aldri pingens |
| Grensesnitt, naboer, endepunkter | — | Fra et vellykket walk |
| Systemidentitet, produsent, modell, serienummer | — | Fra et vellykket walk |
| Helse-OID-er og SNMP-tabeller | — | Fra et vellykket walk |

Brukbar påloggingsinformasjon er et v1- eller v2c-sett med en community string, eller et v3-sett med et brukernavn, funnet gjennom [kjeden av påloggingsinformasjon](#snmp-påloggingsinformasjon-og-påloggingsprofiler). Et tomt sett hoppes over, så en enhet walkes aldri med en gjettet standard-community.

Pakketapet gjenbruker [Ping-monitorens](/docs/monitor/ping-monitor) serie, så det leses likt i hele produktet. Svartiden har sin egen serie, `oneuptime.monitor.ping.round.trip.time`, fordi den vanlige svartiden på en nettverksenhet er SNMP-walkets. Enhetens side **Målinger** viser grensesnittutnyttelse og helse-OID-er i diagrammer; svartiden for den siste timen tegnes i enhetens skuff på kartet.

### Enheter etter lokasjon i diagrammer

Hver måling for en enhet, også for portene, OID-ene og SNMP-tabellene dens, har disse attributtene:

| Attributt | Hva det angir |
| --- | --- |
| `networkDeviceId`, `deviceName` | Enheten |
| `probeId` | Sonden som pollet den |
| `siteId`, `siteName` | [Lokasjonen](/docs/monitor/network-sites) enheten står på |
| `siteCode` | Koden til lokasjonen, når den har en |

Dermed kan ett diagram sammenligne lokasjonene dine, og en lokasjon du legger til senere, kommer med av seg selv. Velg `siteName` under **Grupper etter** i [Målingsutforsker](/docs/telemetry/metrics-explorer) eller i et diagram på et dashbord, eller skriv det i [PromQL](/docs/telemetry/promql):

```text title="PromQL"
# Average round-trip time of each site's devices
avg by (siteName) (oneuptime_monitor_ping_round_trip_time)
```

En enhet du flytter, teller på den nye lokasjonen fra neste polling, og en lokasjon du gir nytt navn, fortsetter som en ny linje under det nye navnet. `siteId` forblir den samme, så filtrer etter den der et navn kan endre seg. En enhet uten lokasjon har ingen av de tre.

### "SNMP failing" er ikke "Down"

En enhet som svarer på ping, men hvis walk feiler, er **Oppe**, merket med **SNMP failing**, og begge halvdelene betyr noe:

- Den er oppe fordi noe svarer på den adressen. Å fargelegge den rød ville lagt en enhet som fungerer fint, inn i hendelsestellingen din.
- Den er SNMP failing fordi grensesnittene, inventaret og helse-OID-ene har sluttet å bli oppdatert, nesten alltid på grunn av påloggingsinformasjon, en deaktivert SNMP-agent eller en ACL. Ingenting annet på siden ville fortalt deg at tallene er frosset.

En enhet der både ping og walk feiler, er rett og slett **Nede**, så merkingen står bare noensinne ved siden av en grønn status.

Monitorer skiller de to på samme måte. **Enhet er tilgjengelig (ICMP)** vurderer pollingens ping for seg, og en ny nettverksenhetsmonitor utløser et varsel, ikke en hendelse, og forblir online når SNMP feiler på en enhet som svarer på ping: se [En ny monitors kriterier](#en-ny-monitors-kriterier).

### Slik leser du en enhets status

Hvert sted som viser en enhet — listen Enheter, en lokasjons Enheter-side, oversikten, kartet — bruker de samme tre avgjørelsene og de samme tilleggene ved siden av.

| Avgjørelse | Betyr |
| --- | --- |
| **Oppe** | Den siste pollingen (ping eller SNMP), eller den bundne monitoren, nådde enheten. |
| **Nede** | Den siste pollingen (ping eller SNMP), eller den bundne monitoren, nådde ikke enheten. |
| **Venter** | Ingen avgjørelse: aldri pollet, polling slått av, ingen sonde tildelt, ingen monitor bundet, eller den bundne monitoren er slått av eller arkivert. |

| Tillegg | Vises når | Hva du gjør |
| --- | --- | --- |
| **Foreldet** | Ingen polling er forsøkt på godt over enhetens intervall. | Kontroller at enhetens sonde er online og henger med flåten sin. Mens sonden dens er på etterskudd, beholder enhetens monitorer statusen sin til pollingen dens kommer. |
| **Spørringer slått av** | Pollingen av enheten er slått av, så ingenting kontrollerer den: den har ingen status, og lokasjonen ser bort fra den. | Slå på **Polling Enabled** igjen; enheten har en status igjen etter neste polling. |
| **Ingen sonde** | Enheten polles av en sonde, men har ingen. | Tildel en sonde som kan nå den; ingenting poller den før det. |
| **Ingen monitor** | Enheten bruker [overstyringen med bundet monitor](#overstyringen-med-bundet-monitor), og ingenting er bundet. | Bind en monitor, eller bytt den tilbake til polling med sonde. |
| **SNMP failing** | Oppe på ping, men det siste SNMP-walket feilet. | Kontroller påloggingsinformasjonen, SNMP-agenten eller en ACL. |
| **Overvåking slått av** | Overvåkingen av den bundne monitoren er slått av, så enheten viser **Venter** i stedet for statusen monitoren ble stående med. | Slå på overvåkingen av monitoren igjen, eller bind en annen monitor. |
| **Monitor arkivert** | Den bundne monitoren er arkivert, så enheten viser **Venter** i stedet for statusen monitoren ble stående med. | Hent monitoren ut av arkivet, eller bind en annen monitor. |

Listen **Enheter** har et filter **SNMP** med tre verdier: **OK** (det siste walket lyktes), **Feiler** (det siste walket feilet) og **Not configured** (bare ping, ingen påloggingsinformasjon eller aldri pollet). "Hvilke enheter har påloggingsinformasjon som har sluttet å virke" er ett klikk unna. Listens kolonne **Grensesnitt (oppe / nede)** viser **Ingen SNMP** i stedet for `0 / 0` for en enhet som pinges og aldri walkes: null fungerende porter ville vært en annen påstand, og en feil påstand. Den viser **Ikke lest** når **Walk Interfaces** er slått av, og en strek når ingen poller enheten.

## SNMP-påloggingsinformasjon og påloggingsprofiler

En enhet walkes med det første brukbare settet med påloggingsinformasjon som finnes i denne rekkefølgen, og søket stopper ved første treff:

```mermaid title="Hvilken påloggingsinformasjon et walk bruker"
flowchart TB
    Own{"Pålogging<br/>skrevet på<br/>enheten?"}
    Profile{"En påloggingsprofil<br/>på enheten?"}
    Site{"En standardprofil<br/>på lokasjonen?"}
    WalkOwn["Walk med<br/>enhetens egen"]
    WalkProfile["Walk med<br/>den profilen"]
    WalkSite["Walk med<br/>lokasjonens profil"]
    PingOnly["Bare ping"]
    Own --->|"Ja"| WalkOwn
    Own -->|"Nei"| Profile
    Profile --->|"Ja"| WalkProfile
    Profile -->|"Nei"| Site
    Site --->|"Ja"| WalkSite
    Site -->|"Nei"| PingOnly
```

Lokasjonstrinnet leser enhetens egen lokasjon og ikke lenger: en enhet i en Unit tar ikke en profil som er satt på Region over den. En lokasjons standardsonde når derimot nedover i treet, fordi en sonde kopieres til enheten én gang mens påloggingsinformasjon leses på nytt ved hver polling; [Nettverkslokasjoner](/docs/monitor/network-sites#standardverdier-for-overvåking) har detaljene.

**SNMP Port** hører til enheten, ikke til påloggingsinformasjonen, så den gjelder uansett hvilken av dem enheten walkes med. En enhet der porten står på 161, walkes på porten til profilen påloggingsinformasjonen kommer fra, og på 161 uten en profil. Siden **Innstillinger** for enheten sier hvilken port det er.

### Siden SNMP-påloggingsinformasjon

**Nettverk → Innstillinger → SNMP-påloggingsinformasjon** inneholder prosjektets påloggingsprofiler. En profil er ett navngitt sett — en v1- eller v2c-community string, eller en v3-bruker med sikkerhetsnivå, protokoller og nøkler — som så mange enheter og lokasjoner du vil, peker på. Ingenting kopieres til enhetene, så å bytte en community string er én redigering her, og hver enhet som bruker profilen, tar den nye verdien ved sin neste polling.

Hemmeligheter i en profil er kryptert i hvile, og bare roller som kan lese en enhets egen påloggingsinformasjon, kan lese dem. En enhet eller lokasjon som viser profilen sin, viser profilens navn og versjon, aldri hemmelighetene.

En profil som en enhet eller lokasjon fortsatt peker på, kan ikke slettes: slettingen avvises med en telling av det som står i veien. Flytt de enhetene og lokasjonene til en annen profil, eller fjern profilen fra dem, og slett den deretter.

### Gjør en enhet om til bare ping igjen

På enhetens side **Innstillinger** har **Rediger innstillinger** en avkrysningsboks **Ping only — clear this device's own SNMP credentials** i trinnet **SNMP-påloggingsinformasjon**. Den tømmer enhetens egen community string og v3-brukernavn når du lagrer. Den finnes fordi det ikke er opplagt hvilket felt som skal tømmes: en v3-enhet kan fortsatt walkes så lenge brukernavnet finnes, uansett hva annet du tømmer.

Å tømme enhetens egen påloggingsinformasjon tømmer ikke en profil. Hvis enheten eller lokasjonen fortsatt angir en, fortsetter enheten å bli walket med den; fjern også profilen for at enheten bare skal pinges.

### Samlet

Merk enheter i listen **Enheter** og bruk:

- **Set SNMP Credential Profile** / **Clear SNMP Credential Profile**: knytt en profil til et utvalg, eller ta den av.
- **Switch to Probe Polling**: for enheter med overstyringen med bundet monitor. Velg en sonde, så pinges hver merkede enhet etter tidsplanen sin fra da av, og walkes når den har påloggingsinformasjon. En monitor som allerede er bundet, forblir bundet; enhetens status kommer nå fra sonden.
- **Create Ping Monitors**: for enheter med overstyringen med bundet monitor; oppretter en Ping-monitor på hver enhets vertsnavn og binder den, slik at enheten viser Up eller Down.

Siden **Enheter** viser et banner når prosjektet har enheter med overstyringen med bundet monitor uten noe bundet — enheter som ingenting poller og ingenting rapporterer om — og lenker til utvalget som retter dem.

### SNMPv3-kontekster

En agent kan svare for flere enheter på én adresse, hver i sin egen SNMPv3-kontekst: et Brocade-chassis med Virtual Fabrics svarer for hver logisk svitsj i konteksten `VF:` og fabric-ID-en. Legg til én enhet per logisk svitsj på den adressen, med SNMP v3, og sett for hver sin **SNMP v3-kontekst** på siden **Innstillinger**; en enhet uten kontekst spørres i agentens standardkontekst. Konteksten hører til enheten, ikke til påloggingsinformasjonen, så den gjelder uansett hvilken påloggingsprofil enheten bruker. Det samme gjelder **SNMP Port**, med mindre den står på 161.

En sonde fra før SNMPv3-kontekster ville spurt standardkonteksten i stedet, så til den er oppdatert, pinger den bare en slik enhet. Hver SNMPv3-trap nevner også konteksten sin og utløses bare på enheten som spørres i den konteksten; en trap i en kontekst ingen enhet spørres i, logges som ikke matchet.

## Lokasjonens standardverdier for overvåking

En [nettverkslokasjon](/docs/monitor/network-sites#standardverdier-for-overvåking) har to standardverdier for enhetene sine. Dens **Standardsonde** kopieres til en enhet som opprettes på lokasjonen, eller flyttes dit, uten egen sonde. Dens **Standard SNMP-påloggingsprofil** leses ved hver polling av en enhet på lokasjonen som ikke har egen påloggingsinformasjon. Sett begge på en lokasjon, så kan en enhet der legges til med bare adressen, og pinges og walkes fra første polling. Guiden om lokasjoner forteller hvor langt ned i lokasjonstreet hver standardverdi når.

## Overstyringen med bundet monitor

Noe utstyr kan ingen sonde nå eller pinge på en nyttig måte: en enhet bak en NAT, en appliance der helsen bedre vurderes med en HTTP-sjekk, en tjeneste der det virkelige signalet er en portsjekk. For dem har **Rediger innstillinger** på enhetens side **Innstillinger** en **Overvåkingsmetode**:

| Metode | Hva den betyr |
| --- | --- |
| **Sonde** | Standard. Pinges av den tildelte sonden etter dens tidsplan, og walkes via SNMP når den har påloggingsinformasjon. |
| **Bundet monitor** | Statusen til en eksisterende monitor er denne enhetens status. |

Å bytte en enhet til **Bundet monitor** stopper pollingen av den. Sonden, intervallet og pollingbryteren forsvinner fra kortet **Polling & Data Collection**, enhetens gamle pollingresultater slettes, og statusen kommer fra monitoren du binder. Det er valgfritt å binde en: til du gjør det, viser enheten **Venter**, merket med **Ingen monitor**.

Å bytte tilbake til **Sonde** gjenoppretter pollingen og ber om en sonde. En monitor som var bundet, forblir bundet og fortsetter å varsle; den bestemmer bare ikke lenger enhetens status.

De fleste enheter trenger ikke dette. Hver sondepollet enhet har allerede en tilgjengelighetsstatus, så du trenger ikke binde en Ping-monitor for å få en; bind en monitor når du vil ha den monitorens hendelser.

## Polling og datainnsamling

Pollingen ligger på enhetens side **Innstillinger**, på kortet **Polling & Data Collection** (**Rediger Henting**). Standardverdiene passer for en ny enhet, så den trenger ingen finjustering:

| Innstilling | Beskrivelse | Standard |
| --- | --- | --- |
| Sonde | Sonden som poller enheten. | Settes når enheten legges til |
| Polling Enabled | Sonden poller enheten etter tidsplanen nedenfor. Slå den av for å pause pollingen uten å slette enheten. Mens den er av, har enheten ingen status, og lokasjonen ser bort fra den. | På |
| Polling Interval (Minutes) | Hvor ofte sonden poller enheten. Minst 1 minutt. | 5 |
| Walk Interfaces | Walker grensesnittabellene (IF-MIB) ved hver polling: status, båndbredde, utnyttelse og feil for hver port, pluss LLDP- og CDP-naboer for kartet. Mens den er av, har enheten ingen grensesnittall. | På |
| Collect Connected Endpoints | Walker også ARP- og bridge-videresendingstabellene for å finne det som er koblet til enheten: betalingsterminaler, skrivere, telefoner, bærbare datamaskiner. Fra en ARP-tabell fyller den også ut MAC-adressen til enheter som er registrert på de adressene. Koster ekstra walks per polling. | Av |
| OID Collection Template | En delt, navngitt OID-liste som enheten samler inn. Å redigere malen endrer hver tilknyttet enhet ved dens neste polling. | Ingen |
| Device-Specific Health OIDs | Ekstra OID-er som bare denne enheten samler inn, i tillegg til malens. | Ingen |
| Auto-Apply Vendor Health Template | Når enhetens produsent gjenkjennes og dens egen OID-liste er tom, fylles listen fra produsentens mal ved neste polling. | Av; på for enheter som discovery importerer |
| Device-Specific SNMP Tables | Ekstra [SNMP-tabeller](#snmp-tabeller) som bare denne enheten walker, i tillegg til malens. En tabell med samme nøkkel som en maltabell erstatter den på denne enheten. | Ingen |

Alt fra **Walk Interfaces** og nedover krever SNMP-påloggingsinformasjon: på en enhet med bare ping beholdes de innstillingene og har ikke noe walk å gjelde for.

En sonde poller opptil `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` enheter samtidig, 25 som standard, og ber om flere så snart den har plass, så hver enhet polles med intervallet sitt, uansett hvor stor flåten er. Neste polling av en enhet regnes fra et halvt minutt før den forrige, så den står for tur når sonden spør så mange minutter senere, uansett når i minuttet sonden spør. Når flere enheter står for tur enn sonden kan polle, viser **Status** **På etterskudd**, og siden til sonden viser **Polling av nettverksenheter**: [En sonde er på etterskudd](/docs/probe/custom-probe#en-sonde-er-på-etterskudd) sier hva som får den til å ta igjen etterslepet. Sonden poller enhetene som har ventet lengst, først, og en enhet som venter på tur, regnes ikke som offline: monitorene dens beholder statusen sin til pollingen dens kommer (se [Én enhet om gangen](#én-enhet-om-gangen)).

### Walk av grensesnitt

Med **Walk Interfaces** slått på og påloggingsinformasjon funnet følger hver polling hvert grensesnitts drifts- og administrative status, bits inn og ut, utnyttelse og feil. Det samme walket samler inn LLDP- og CDP-naboene for kartet. Naboene, og modellen, serienummeret og fastvaren som leses fra ENTITY-MIB, endres bare når noen flytter en kabel eller bytter maskinvare, så sonden leser dem ved en enhets første polling, deretter én gang i timen, og på nytt ved den første pollingen etter at enheten har startet på nytt eller svarer med et annet systemnavn, en annen beskrivelse eller en annen `sysObjectID`; pollingene imellom beholder det den sist leste. En enhet med **Collect Connected Endpoints** slått på leser naboene sine ved hver polling.

Demp et grensesnitt på enhetens side **Grensesnitt**, for en labport eller en lenke som er koblet fra med vilje, så blir det i inventaret, men forlater varsler og målinger. Et mislykket walk tømmer aldri halvparten av det innsamlede: det siste øyeblikksbildet av grensesnittene blir stående, og enheten merkes med **SNMP failing** så ingen tar det for et aktuelt.

### Produsentenes helsemaler

I redigeringsverktøyet **Health OIDs** bruker **Vendor Health Template** et ferdig sett med OID-er for enhetens produsent. Mange maler leverer også [SNMP-tabeller](#snmp-tabeller), som legges til med **Add a Vendor's Tables** i redigeringsverktøyet **SNMP-tabeller**.

| Produsentmal | Helse-OID-er | SNMP-tabeller |
| --- | --- | --- |
| Generic (Host Resources MIB) | CPU-belastning, totalt og tilgjengelig RAM, belastningsgjennomsnitt | CPU-kjerner (én rad per kjerne, uansett hvordan plattformen nummererer dem) |
| Arista EOS | CPU-belastning, belastningsgjennomsnitt, totalt og tilgjengelig RAM | — |
| Brocade Fabric OS (SAN switches) | Svitsjens tilstand, fastvareversjon, CPU, minne | Svitsjens status, sensorer (temperatur, vifter, strømforsyninger), utskiftbare enheter (FRU-er) |
| Cambium Networks cnMatrix | CPU, RAM, flash, temperatur, forsyningsspenning | Vifter, PoE-porter, redundant strømforsyning |
| Cambium Networks Enterprise Wi-Fi (cnPilot, XV, XE, XH) | CPU, ledig minne, Wi-Fi-klienter, tilkobling til cnMaestro | Wi-Fi-radioer (bånd, kanal, bredde, sendeeffekt, klienter, støygulv, airtime, tilstand), SSID-er |
| Cisco IOS / IOS-XE | CPU, brukt og ledig minne, temperatur, viftetilstand, strømforsyningstilstand | — |
| Cisco MDS 9000 (SAN switches) | CPU, minne | Strømforsyninger, moduler, vifteskuffer, VSAN-er |
| Dell Force10 / OS9 | CPU, minne | — |
| Extreme Networks EXOS / Switch Engine | CPU, temperatur, alarm for overtemperatur, strømtilstand | Strømforsyninger, vifter, minne per spor, stabelmedlemmer |
| Extreme Networks Fabric Engine / VOSS | vIST-økt, antall I-SID-er | Fabric-adjacencies (IS-IS) navngitt etter naboen, CPU og minne per spor, temperatursensorer, vifter, strømforsyninger |
| Extreme Networks IQ Engine (HiveOS) Access Points | CPU, minne, Wi-Fi-klienter, temperatur | Wi-Fi-radioer (kanal, sendeeffekt, støygulv), SSID-er |
| Extreme Networks Wireless Controller (XIQ-C, ExtremeWireless) | Tilgangspunkter, aktive tilgangspunkter, Wi-Fi-klienter | Tilgangspunkter (tilstand, klienter, adresse, programvare), Wi-Fi-radioer (bånd, kanal, bredde, støygulv, opptatt airtime), WLAN-er (SSID, klienter) |
| Fortinet FortiGate | CPU, minne, disk | — |
| HPE / Aruba ProCurve | CPU, totalt og ledig minne | — |
| HPE Aruba Instant (AOS 8) | Klyngenavn, fastvareversjon, conductor | Tilgangspunkter (status, modell, CPU, minne), Wi-Fi-radioer navngitt etter tilgangspunkt (kanal, sendeeffekt, støygulv, utnyttelse, klienter, tilstand), SSID-er (klienter) |
| HPE Aruba Mobility Controller (AOS 8) | Tilgangspunkter, Wi-Fi-klienter, kontrollerens rolle | Tilgangspunkter (status, modell, AP-gruppe), Wi-Fi-radioer navngitt etter tilgangspunkt (bånd, kanal, sendeeffekt, utnyttelse, klienter, modus), SSID-er (klienter, tilgangspunkter oppe og nede), prosessorer, minne |
| Huawei VRP | CPU, minne, temperatur | — |
| Juniper Junos | CPU, minnebuffer, temperatur | — |
| MikroTik RouterOS | CPU-belastning, temperatur, spenning | — |
| Palo Alto PAN-OS | Administrasjons-CPU, øktutnyttelse, aktive økter | — |
| Sophos Firewall (SFOS / XGS) | Minne, disk, swap, HA-tilstand og peerens tilstand, IPsec-tjeneste, CPU-temperatur (SFOS v22 og nyere) | IPsec-tunneler (status krever SFOS v20 og nyere), CPU-kjerner |
| TP-Link Omada Access Points (EAP) | Wi-Fi-klienter | — |
| Ubiquiti EdgeOS / EdgeSwitch / UniFi Switches | CPU-belastning, totalt og tilgjengelig RAM | — |
| Ubiquiti UniFi Access Points | Isolert tilstand, belastningsgjennomsnitt, totalt og tilgjengelig RAM | Wi-Fi-radioer (bånd, airtime), SSID-er (bånd, kanal, klienter, sendeeffekt, tilkoblingskvalitet), CPU-kjerner |

Malens OID-er kopieres til enhetens egen liste, der du kan beskjære eller utvide dem. Etter at det første walket har identifisert produsenten, tilbyr enhetens oversikt den tilsvarende malen så lenge den vil legge til noe, og **Legg til tilstandssjekker** legger den til med ett klikk. Matchingen leser enhetens `sysObjectID`, og dens `sysDescr` der ett enterprisenummer rommer to operativsystemer: Extreme Fabric Engine på universell maskinvare rapporterer det samme enterprisenummeret (1916) som EXOS, og bare beskrivelsen (`…-FabricEngine (9.0.4.0)`) skiller dem. UniFi-tilgangspunkter skilles fra Ubiquitis rutere på samme måte (`U6-Pro 6.6.50.15098`), også når eldre fastvare svarer med Net-SNMP-grenen, og IQ Engine-tilgangspunkter fra Aerohive-svitsjene som deler grenen deres (`AP230, HiveOS 8.2r1`).

Enheter med **Auto-Apply Vendor Health Template** slått på får malens OID-er og tabeller ved første polling: enheter som en automatisk importregel henter inn, og enheter som importeres fra **Se gjennom resultater** med bryteren for produsentmal slått på, slik den er med mindre du slår den av. For å gi mange enheter malen sin samtidig, som en oppdaget flåte fra før bryteren fantes, merker du dem i listen **Enheter** og bruker **Bruk produsentmal** (se [Endre mange enheter samtidig](#endre-mange-enheter-samtidig)).

Å bruke en produsentmal er en engangskopi, så ingenting spres når malen endres. For alt utover én enkelt enhet bruker du heller en **OID Collection Template**; produsentmalene tilbys som utgangspunkt når du oppretter en.

### Maler for OID-innsamling

En **OID Collection Template** (**Nettverk → Innstillinger → Maler for OID-innsamling**) er en navngitt OID-liste, som regel navngitt etter en enhetstype som "Cisco Catalyst 9300", som så mange enheter du vil, knyttes til. Koblingen er levende, ikke en kopi: en enhets OID-liste settes sammen ved hver polling, så å redigere en mal endrer hva hver tilknyttet enhet samler inn ved neste polling, uten noe synkroniseringstrinn.

Før du bygger en, sjekk at du trenger den. Bits inn og ut per port, driftsstatus, utnyttelse og feil per sekund samles inn for hver port ved hver polling uten noen OID-er i det hele tatt (se [Walk av grensesnitt](#walk-av-grensesnitt)), og de kan allerede gi varsler per port. Maler er for det som ikke er per port: CPU, minne, temperatur, vifter, strømforsyninger, BGP-peers.

Hvis du kommer fra Zabbix:

| Zabbix | OneUptime |
| --- | --- |
| Template | OID Collection Template |
| Item | En OID i den malen |
| Discovery-regelen "Network interfaces by SNMP" med item-prototyper | Innebygd og alltid på for grensesnittellerne: ingenting å skrive |
| Trigger | Monitorkriterier |
| Trigger-prototype, én per oppdaget grensesnitt | Et kriterium med **Grensesnitt** satt til `*`, som spres ut per port |
| Discovery-regel over en hvilken som helst annen SNMP-tabell (tunneler, radioer, vifter) med item-prototyper | En [SNMP-tabell](#snmp-tabeller) i malen |
| Trigger-prototype på en slik tabell | Et kriterium SNMP Table Value eller SNMP Table Row Is Unhealthy med **Row** satt til `*` |
| Vertsgruppe | Etiketter |
| Handlingen "Link template on host discovery" | En automatisk importregels **OID Collection Template** |
| Handling på en vertsgruppe ("varsle for hver svitsj") | En [varslingspolicy](#varslingspolicyer) |

En OID i en mal samles inn slik den er skrevet, så en OID som peker på én rad i en tabell (`…ifSpeed.3`), samler bare inn den raden, uansett hva som ligger på indeks 3 den dagen det polles. Alt som er en liste — tunneler, radioer, vifter, naboer — hører hjemme i en [SNMP-tabell](#snmp-tabeller), som walker hver rad og følger radene etter hvert som de kommer og går. Grensesnittdata per port trenger ingen av delene: grensesnittwalket registrerer driftsstatus, bits inn og ut per sekund, utnyttelse og en samlet feilrate per sekund som serier. Feil per retning, forkastede pakker, administrativ status og lenkehastighet går inn i enhetens grensesnittinventar, men er ikke serier og kan ikke gi varsler.

Det finnes tre måter å knytte enheter på, og i en flåte som discovery fortsetter å finne, er den tredje viktigst:

- Én enhet om gangen, på enhetens kort **Polling & Data Collection**.
- Samlet, ved å merke enheter i listen **Enheter** og bruke **Set OID Collection Template**. Listens kolonne **Mal** viser hvilke enheter som er knyttet til hva.
- Automatisk, ved å sette en OID Collection Template på en automatisk importregel, slik at hver enhet en skanning importerer, knyttes til i samme øyeblikk som den opprettes.

En enhet samler først inn malens OID-er og deretter sine egne **Device-Specific Health OIDs**. Når begge angir samme OID, samles den inn én gang, med enhetens navn og beskrivelse som vinner, og malens oppføringer beholder plassen sin, så enhetsspesifikke tillegg kan aldri skyve dem ut.

| Grense | Verdi |
| --- | --- |
| Helse-OID-er en enhet poller | 200 |
| OID-er i en mal | 150 |
| En tilknyttet enhets egne OID-er | 50 |
| En ikke-tilknyttet enhets egne OID-er | 200 |

Grensene legges sammen, så en tilknyttet enhet kan aldri polle mer enn 200 OID-er. Å gå over er en valideringsfeil når du lagrer, aldri et stille kutt ved polling, og å knytte en enhet som allerede har mer enn 50 egne, avvises med en melding som sier hvor mange som må fjernes.

En mal som enheter fortsatt er knyttet til, kan ikke slettes. Fjern koblingen først, for eksempel med massehandlingen **Clear OID Collection Template**, slik at en sletting aldri i stillhet stopper innsamlingen i en hel flåte.

### Egne OID-er

Legg til de OID-ene du vil samle inn ved hver polling, i en mal eller som enhetsspesifikke tillegg:

| Felt | Beskrivelse | Påkrevd |
| --- | --- | --- |
| OID | Den numeriske OID-en, for eksempel 1.3.6.1.2.1.1.1.0. | Ja |
| Navn | Et lettlest navn på OID-en, for eksempel sysDescr. | Nei |
| Beskrivelse | Hva OID-en representerer. | Nei |

Innsamlede verdier vises i diagrammer på enhetens side **Målinger**, og kriteriene **SNMP OID-verdi**, **SNMP OID finnes** og **SNMP OID-rate (per sekund)** varsler om dem. En teller (Counter32 eller Counter64) bare vokser, så varsle på hvor fort den har vokst siden forrige polling. OID-velgeren i de kriteriene viser OID-ene den valgte enheten samler inn, malens og dens egne, så det er ingenting å skrive.

Lange OID-lister deles over flere SNMP GET-forespørsler slik at hver får plass i ett UDP-datagram. Hvis du holdt OID-listene dine korte fordi en eldre versjon rapporterte en enhet som svarte `tooBig`, som offline, trenger du ikke det lenger.

### Finn OID-er med en SNMP-walk

En enhets side **SNMP-walk**, under **Mer** i menyen, viser hver OID enheten svarer på, med type, verdi og, der OneUptime kjenner MIB-en, navn. Det er den `snmpwalk` du ellers ville kjørt fra sondens nettverk, kjørt av enhetens egen sonde med påloggingsinformasjonen OneUptime har lagret for den, som aldri når nettleseren din.

Skriv en numerisk OID under **Start-OID**, eller trykk på et av startpunktene under det: **Alt**, **System**, **Grensesnitt**, **Vertsressurser** eller **Leverandørspesifikk**. Trykk deretter på **Start walk**. Sonden plukker opp walken innen ti sekunder og sender én forespørsel om gangen, høyst 1 000 OID-er på høyst 45 sekunder, så en walk aldri oversvømmer enheten. Er det mer å lese, leser **Fortsett walk** de neste 1 000 fra der den stoppet. En enhet har én walk om gangen, og walkene lagres i to dager.

Hver rad sier hvor OID-en er kjent: en verdi som en leverandørs helsemal samler inn, en kolonne i SNMP-tabellen til en leverandørmal, en teller som grensesnitt-walken allerede viser i diagrammer for hver port, eller en OID under leverandørens MIB. Fra en rad:

- **Samle inn** legger OID-en til enhetens **Device-Specific Health OIDs**: hver polling samler den inn fra den neste, og enhetens side **Målinger** viser den i et diagram. På en enhet som er koblet til en OID Collection Template, kan radens meny i stedet legge den til malen, for hver enhet som bruker den.
- **Opprett varsel** vises når OID-en samles inn, og åpner en ny nettverksenhetsmonitor for enheten med ett kriterium på OID-en. En teller starter på **SNMP OID-rate (per sekund)** og en måler på **SNMP OID-verdi**, begge over en terskel du setter selv; en oppetid varsler under ti minutter (enheten startet på nytt), alt annet når det endrer seg fra verdien som ble lest.
- **Kopier OID**, i radens meny, kopierer OID-en.

**Last ned**, ved siden av sammendraget av walken, lagrer det walken leste, som en fil: **snmpwalk-tekst (.txt)**, én OID per linje slik `snmpwalk -On` skriver den, som alle SNMP-verktøy og all leverandørstøtte kan lese, eller **CSV-regneark (.csv)** med navnet, MIB-en, typen og verdien til hver OID. Filen inneholder hver OID walken leste, også fortsatte walker, uansett hva filteret viser, og har navn etter enheten, undertreet og tidspunktet den ble lagret. Alle som kan lese enhetens siste walk, kan laste den ned.

En walk som feiler, sier hvorfor, og hva du bør kontrollere: en enhet som ikke svarer (SNMP slått av, UDP 161 blokkert eller, på v1 og v2c, en feil community-streng, som en agent ignorerer uten et ord), en SNMPv3-bruker, et passord eller en protokoll som enheten avviste, eller en del av treet som SNMP-visningen til påloggingsinformasjonen utelater. En walk som stopper underveis, beholder det den har lest. En walk krever tillatelsen **Create Network Device Diagnostic** og en sonde som er ny nok til SNMP-walk: med en eldre ber siden deg oppdatere den.

### Walk av mange enheter samtidig

Når én verdi betyr noe på tvers av en hel flåte, for eksempel CPU-en på hver ruter eller temperaturen på hver svitsj på en lokasjon, kjører du walk av enhetene samlet i stedet for én enhetsside om gangen. Merk dem i listen **Enheter**, ved å krysse av rader eller merke alle enhetene filtrene treffer, og bruk **SNMP-walk** i **Massehandlinger**. Eller trykk på **Sammenlign med andre enheter** i menyen til en OID på en enhets egen side **SNMP-walk**: siden åpnes med den enheten valgt og den OID-en som startpunkt, og du legger til resten. Siden ligger også under **Nettverk → Avansert → SNMP-walk**, der du velger enheter én og én eller alle enheter med en etikett.

Walken av hver enhet kjøres slik enhetens egen side kjører den: av enhetens egen sonde, med SNMP-påloggingsinformasjonen OneUptime har lagret for den (v1, v2c eller v3, fra enheten, påloggingsprofilen eller lokasjonen), høyst 1 000 OID-er per enhet. Det kjøres walk av opptil 50 enheter om gangen. Start ved én OID for å sjekke den verdien på hver enhet, eller ved et undertre for å sammenligne hva enhetene viser under det. Svaret fra hver enhet vises så snart det kommer, og siden venter opptil fem minutter på den tregeste sonden.

Resultatene viser hver OID en enhet svarte på, én OID per rad:

- **Besvart av** sier hvor mange av enhetene der walken nådde OID-en, som svarer på den, og kan åpnes for å vise hver enhets egen verdi. En enhet der walken stoppet ved grensen før OID-en, telles aldri som en enhet uten den.
- En verdi som alle enheter leser likt, vises én gang; tall som er ulike, vises som det laveste og det høyeste, og tekst som er ulik, som antallet ulike verdier.
- **Bare OID-er som noen enheter ikke svarer på**, ved siden av filteret, beholder bare OID-ene som en del av flåten ikke har.
- **Samle inn på 12 enheter** legger OID-en til hver enhet som svarer på den og ikke samler den inn ennå, slik **Samle inn** gjør på én enhet: én gang per enhet, aldri to ganger, og en enhet som avviser, for eksempel fordi listen er full, nevnes med årsaken mens de andre går videre. Når disse enhetene er koblet til en OID Collection Template, kan radens meny i stedet legge OID-en til malen, for hver enhet som bruker den.

Over resultatene står hver enhet der walken ikke ble fullført, med årsaken og hva som må rettes: ingen sonde, ingen SNMP-påloggingsinformasjon, avvist påloggingsinformasjon, ikke noe svar eller ingen rapport fra sonden. Navnet på en enhet åpner enhetens egen side **SNMP-walk** på denne walken av den, der **Fortsett walk** leser videre og **Opprett varsel** åpner en ny monitor. **Last ned CSV** lagrer hver OID fra hver enhet i én fil, med enhetens navn i første kolonne. Sidens adresse tar vare på enhetene og OID-en, så en ny innlasting eller en delt lenke åpner den samme walken, og walkene lagres i to dager.

### SNMP-tabeller

Noe av det en enhet vet, er en liste: én rad per IPsec-tunnel, Wi-Fi-radio, SSID, fabric-nabo, vifte eller strømforsyning. En SNMP-tabell defineres av kolonnene sine, og hver rad walkes ved hver polling, så en tunnel som legges til, får nytt navn eller slettes, følges uten at noen redigerer noe.

| Felt | Hva det gjør |
| --- | --- |
| Navn og nøkkel | Hva tabellen heter. Nøkkelen (bokstaver, sifre og understreker, laget fra navnet når den står tom) er det kriterier, målinger og malvariabler bruker, så å gi en tabell nytt navn ødelegger aldri et varsel. |
| Type | Hva radene er: VPN-tunneler, Wi-Fi-tilgangspunkter, Wi-Fi-radioer, Wi-Fi-SSID-er, rutingnaboer, maskinvare eller generisk. Wi-Fi-typene mater enhetens [Wi-Fi-side](#fanen-wi-fi). |
| Kolonner | Kolonne-OID-ene som skal samles inn (tabelloppføringens OID pluss kolonnenummeret, for eksempel `1.3.6.1.4.1.2604.5.1.6.1.1.1.1.9` for statusen til en Sophos-tunnel), hver med et navn og eventuelt en enhet, en rolle (status, bånd, kanal, kanalbredde, sendeeffekt, klienter, støygulv, utnyttelse, SSID), verdietiketter og friske verdier. |
| Radnavn | Valgfrie kolonner der verdiene gir hver rad et navn, for eksempel en tunnels tilkoblingsnavn. Uten dem får radene navn etter indeksen sin. Et navn kan komme fra en søskentabell som deler indeksen (Fabric Engine gir IS-IS-adjacencies navn fra `rcIsisAdjHostName`), eller fra en overordnet tabell der indeksen innleder denne tabellens (Aruba Instant gir hver radio navn etter tilgangspunktet). En tabell som er indeksert etter et navn (ArubaOS indekserer SSID-ene sine etter SSID), får navn etter den dekodede indeksen. |
| Radgrense | Hvor mange rader som beholdes: 100 som standard, høyst 250. |

Tall leses som tall, og tekst som begynner med et tall, leses som det tallet (`"36"`, `"-95 dBm"`, `"80MHz"`), fordi mange produsenter legger tall i strenger. Sett en kolonnes verditype til **Text only** for verdier som bare ser numeriske ut. **Value labels** gjør koder om til ord (`0=inactive, 1=active`): råverdien er fortsatt det som vises i diagrammer og sammenlignes, etiketten er det som vises. **Healthy values** (`1`) sier hvilke verdier som betyr at alt er bra: de fargelegger raden på enhetens side **SNMP-tabeller** og driver kriteriet **SNMP-tabellrad er ikke feilfri**.

Noen kolonner i produsentmaler **justerer** også tallet de leser, for MIB-er som holder en verdi i en egen enhet: ArubaOS rapporterer sendeeffekten doblet (leses × 0.5), Aruba Instant støygulvet uten fortegn (× −1), Aerohive støygulvet pluss 256 (− 256), og Extremes kontroller kanalbredden i trinn på 20 MHz (× 20). Det justerte tallet er det som vises, tegnes i diagrammer og sammenlignes, så **Noise Floor Større enn -80** betyr det samme hos hver produsent, og tabellredigeringen viser utregningen under kolonnen.

Tabeller kommer fra en [OID Collection Template](#maler-for-oid-innsamling), delt av hver tilknyttet enhet (opptil 10 tabeller), eller fra enheten selv under **Device-Specific SNMP Tables** (opptil 10 til). De slås sammen etter nøkkel ved hver polling, malen først, og en enhetstabell med samme nøkkel erstatter malens. Begge redigeringsverktøyene tilbyr **Add a Vendor's Tables**.

Sonden walker hver kolonne som et undertre, innenfor et budsjett på 30 sekunder som alle tabellene på enheten deler. En tabell som ikke kan walkes, sier hvorfor og får aldri pollingen til å feile: enhetens side **SNMP-tabeller** beholder de siste gode radene og sier at det siste walket feilet, mens kriterier bare vurderer det dette walket produserte, så en tidsavbrudd leses aldri som en tom tabell. Hver numerisk celle registreres som målingen `oneuptime.monitor.snmp.table.value`, med attributtene `snmpTableKey`, `snmpTableName`, `snmpTableColumn`, `snmpTableColumnOid`, `snmpTableRow` og `snmpTableRowIndex`, så et dashbord kan vise hver tunnels status eller hver radios sendeeffekt i et diagram, og en målingsmonitor kan gruppere etter `snmpTableRow`.

### Fanen Wi-Fi

En enhet der walket inkluderer en Wi-Fi-tabell — tilgangspunkter, radioer eller SSID-er, slik Wi-Fi-produsentmalene tar dem med — får en side **Wi-Fi**. Den åpner med tilgangspunkter oppe (på en kontroller), radioer på, klienter og SSID-er, og viser deretter hvert tilgangspunkt en kontroller styrer, med tilstand, radioer og klienter; hver radio med bånd, kanal, frekvens, kanalbredde, sendeeffekt, klienter, støygulv og airtime; og hver SSID med bånd og klienter. Kolonner finnes etter rollen sin, så tabellene til enhver produsent som merker kolonnene sine, vises på samme måte.

Produsentene deler opp disse opplysningene ulikt, og siden setter dem sammen igjen:

- Frekvensen regnes ut fra båndet og kanalen med 802.11-kanalplanen (2.4, 5 og 6 GHz). En kontroller som rapporterer frekvensen der MIB-en sier kanal (Extremes), leses omvendt.
- En radio som ikke rapporterer noe bånd, plasseres etter kanalen: 1 til 14 er 2.4 GHz, 32 til 177 er 5 GHz, og et nummer som bare 6 GHz bruker (37, 53, 181…), er 6 GHz.
- UniFi rapporterer kanal, sendeeffekt og klienter per SSID: en radio henter dem fra SSID-ene på båndet sitt.
- Aruba teller klienter per radio: et tilgangspunkts klienter er radioenes.
- Et grensesnitt som ikke sender ut noe nettverk (IQ Engine viser hvert grensesnitt, med N/A for dem), vises ikke som SSID.
- Et nettverk et tilgangspunkt kjører for seg selv, er ikke en SSID, så det blir verken vist eller telt: UniFis trådløse mesh-forbindelse (`vwire-…`) og nettverket for å adoptere nye UniFi-enheter (`element-…`), og WDS- og mesh-tjenestene til en Extreme-kontroller. En skjult SSID du har opprettet selv, vises som alle andre.

På en enhet som ikke rapporterer Wi-Fi ennå, nevner siden produsentens mal, matchet fra siste polling på samme måte som automatisk bruk matcher den, og bruker den med **Bruk mal**; radioene dukker opp etter neste polling.

### Støttede Wi-Fi-produsenter

Hva hver Wi-Fi-produsent rapporterer via SNMP, og hva bare skyen deres har:

| Produsent | Tilgangspunkter og kontrollere | Produsentmal | Lest via SNMP | Krever produsentens sky-API (ikke bygget) |
| --- | --- | --- | --- | --- |
| Cambium Networks | Enterprise Wi-Fi-tilgangspunkter (cnPilot, XV, XE, XH) | Cambium Networks Enterprise Wi-Fi (cnPilot, XV, XE, XH) | Hver radios bånd, kanal, bredde, sendeeffekt, klienter, støygulv, airtime og tilstand; SSID-er; CPU, minne | Flåtevisninger i cnMaestro |
| Ubiquiti UniFi | UniFi-tilgangspunkter (UAP, U6, U7, UK) | Ubiquiti UniFi Access Points | Hver radios bånd og airtime; hver SSID-s kanal, klienter og sendeeffekt; CPU per kjerne, minne | Data per klient og visninger per site i UniFi Network-applikasjonen |
| HPE Aruba | Instant-klynger (AOS 8), gjennom den virtuelle kontrolleren | HPE Aruba Instant (AOS 8) | Hvert tilgangspunkts status, CPU og minne; hver radios kanal, sendeeffekt, støygulv, utnyttelse, klienter og tilstand; SSID-er med klienter | — |
| HPE Aruba | Mobility Controllers (AOS 8) | HPE Aruba Mobility Controller (AOS 8) | Hvert styrte tilgangspunkts status; hver radios bånd, kanal, sendeeffekt, utnyttelse og klienter; SSID-er med klienter; kontrollerens CPU og minne | — |
| HPE Aruba | Tilgangspunkter på AOS 10, styrt av Aruba Central | — | Tilgjengelighet (ping) | Radioer, SSID-er og klienter: Aruba Central-API-et |
| Extreme Networks | IQ Engine-tilgangspunkter (HiveOS) | Extreme Networks IQ Engine (HiveOS) Access Points | Hver radios kanal, sendeeffekt og støygulv; SSID-er; CPU, minne, klienter, temperatur | Klient- og flåtevisninger i ExtremeCloud IQ |
| Extreme Networks | ExtremeCloud IQ Controller (tidligere Extreme Campus Controller) og ExtremeWireless-kontrollere | Extreme Networks Wireless Controller (XIQ-C, ExtremeWireless) | Hvert tilgangspunkts tilstand og klienter; hver radios bånd, kanal, bredde, støygulv og opptatt airtime; WLAN-er med klienter | — |
| TP-Link | Omada-tilgangspunkter (EAP) | TP-Link Omada Access Points (EAP) | Antall klienter, på fastvare med TP-Links EAP-klient-MIB | Radioer, kanaler og SSID-er: Omada Controller-API-et |
| Juniper | Mist-tilgangspunkter | — | Tilgjengelighet (ping); tilgangspunkter som går opp og ned, gjennom Mists webhooks | Alt annet: Mists sky-API |

Malene matches fra hver enhets `sysObjectID` og `sysDescr`, så automatisk bruk, **Match hver enhets produsent** i massehandlingen **Bruk produsentmal** og Wi-Fi-siden velger dem uten å få beskjed, unntatt TP-Links, som du bruker selv. Slik slår du på SNMP, per produsent:

- **Cambium**: i cnMaestro settes SNMP per AP-gruppe (Configuration → Wi-Fi Profiles → AP Groups → Management → SNMP), med en v2c-community eller en v3-bruker. Legg til hvert tilgangspunkt.
- **Ubiquiti UniFi**: slå på SNMP i UniFi Network-applikasjonen, som setter det på enhetene den styrer. Legg til hvert tilgangspunkt.
- **HPE Aruba Instant**: slå på SNMP for klyngen og legg til adressen til den virtuelle kontrolleren som én enhet; den svarer for hvert tilgangspunkt.
- **HPE Aruba Mobility Controller**: legg til kontrolleren; campus-tilgangspunkter svarer ikke på SNMP selv.
- **Extreme IQ Engine**: slå på SNMP i nettverkspolicyen som ExtremeCloud IQ sender til tilgangspunktene, og legg til hvert tilgangspunkt.
- **Extreme Wireless Controller**: slå på SNMP i kontrollerens administrasjonsinnstillinger og legg til kontrolleren.
- **TP-Link Omada**: slå på SNMP for siten i Omada Controller (Network Config → SNMP), legg til tilgangspunktene og bruk malen fra siden Innstillinger eller med **Bruk produsentmal**.
- **Juniper Mist**: Mist-tilgangspunkter svarer ikke på SNMP. Legg dem til som enheter med bare ping for tilgjengeligheten, og send Mists webhook `device-updowns` til en [monitor for innkommende forespørsler](/docs/monitor/incoming-request-monitor) for å gjøre et tilgangspunkt som går offline, til en hendelse.

En kontrollers tabell beholder opptil 250 rader: på en kontroller med mer enn 250 tilgangspunkter eller radioer vises ikke resten, og tabellen sier fra. Antallet tilgangspunkter og klienter er helse-OID-er, så de teller alt.

### Transceivere

SFP-, SFP+-, SFP28- og QSFP-optikken i en enhets porter leses ved hver polling som walker grensesnitt: det er ingenting å slå på og ingen mal å bruke. For hver optikkmodul beholder OneUptime:

- Hva den er: produsent, delenummer, serienummer, revisjon, type og bølgelengde, slik modulen rapporterer dem. Tredjepartsmoduler (FS.com, FLEXOPTIX, Carritech og resten) leses på samme måte som svitsjprodusentens egne.
- Målingene: temperatur, forsyningsspenning, laserens biasstrøm og sendt og mottatt effekt, fra den digitale optiske overvåkingen (DOM, også kalt DDM). En QSFP rapporterer effekt og bias per lane.
- Enhetens egne terskler: de lave og høye advarsels- og alarmgrensene svitsjen rapporterer for hver måling. En modul vurderes mot dem og ingenting annet; OneUptime finner aldri på egne grenser.
- En måneds mottatt effekt: døgngjennomsnittet for den svakeste lanen de siste 30 dagene. En skitten kontakt, en bøyd fiber eller en modul som slites, vises her uker før lenken faller.

Enhetens side **Grensesnitt** åpner med et kort **Transceivere**: problemene først, deretter én rad per modul med porten, hva den er, en status i ord og målingene. En måling over en terskel fargelegges og navngis (**Lav alarm**, **Høy advarsel**), og et lite diagram over månedens mottatte effekt står ved siden av RX-verdien; raden til en QSFP viser den dårligste lanen. Klikk på en rad for å se hver lane mot hver terskel, utviklingen i mottatt effekt med den beste dagen og modulens identitet. En enhet som ikke rapporterer noen optikk, med bare kobberporter eller en agent som ikke eksponerer dem, viser ikke noe kort.

| Status | Betyr |
| --- | --- |
| Frisk | Hver måling som enheten har terskler for, ligger innenfor dem. |
| Advarsel | En måling er ved eller over en advarselsterskel. |
| Alarm | En måling er ved eller over en alarmterskel, eller enheten melder signaltap eller senderfeil. |
| Ikke oppdaget | Porten hadde en modul og rapporterer ikke lenger noen, mens porten fortsatt er aktivert. Siden nevner fortsatt hva som satt der. |
| Ingen terskler | Modulen rapporterer målinger, men enheten rapporterer ingen grenser å vurdere dem mot. Varsle om dem med **SNMP-transceiver-måling**. |
| Oppdaget | Modulen rapporterer ingen diagnostikk i det hele tatt: vanlig for kobber-SFP-er og direct-attach-kabler. |
| Port deaktivert | Porten er stengt, så laseren er slått av med vilje: målingene vises, men vurderes aldri. |

Enhetens `sysObjectID` velger hvor målingene kommer fra: produsentens egen tabell først, der den har det standardtabellen mangler, og ENTITY-SENSOR-MIB som reserve.

| Enheter | Lest fra | Terskler |
| --- | --- | --- |
| Cisco | CISCO-ENTITY-SENSOR-MIB, matchet til porter gjennom ENTITY-MIB | Ja |
| Arista | ENTITY-SENSOR-MIB, med terskler fra ARISTA-ENTITY-SENSOR-MIB | Ja |
| Juniper | JUNIPER-DOM-MIB, med målinger per lane for moduler med flere lanes | Ja |
| HPE Comware og H3C | HH3C-TRANSCEIVER-INFO-MIB | Ja |
| HPE Aruba ProCurve / ArubaOS-Switch | HP-ICF-TRANSCEIVER-MIB | Ja |
| MikroTik RouterOS | MIKROTIK-MIB (`mtxrOpticalTable`), med flagg for signaltap og senderfeil | Nei |
| Cambium Networks cnMatrix (4.5 og nyere) | CAMBIUM-NETWORKS-TRANSCEIVER-MIB | Nei |
| Brocade Fabric OS | FA-EXT-MIB (`swSfpStatTable`), lest som tekst: `-inf` betyr ikke noe lys | Nei |
| Alle andre enheter | ENTITY-SENSOR-MIB (RFC 3433), matchet til porter gjennom ENTITY-MIB | Nei |

Den første pollingen leser alt. Senere pollinger leser bare det som endres — målingene, og serienumrene som avslører en byttet modul — og resten (terskler, identitet, hvilken modul som står i hvilken port) leses på nytt når en modul settes inn, tas ut eller byttes, og minst én gang i timen. En enhet uten noen av disse MIB-ene koster én forespørsel per MIB som prøves. Lesingen har sitt eget budsjett på 20 sekunder, og en lesing som får tidsavbrudd eller avbrytes, beholder enhetens siste gode moduler i stedet for å rapportere dem som borte.

En modul som mangler i en aktivert port, vises med en gang som **Ikke oppdaget** på siden, og teller som manglende for varsler etter to pollinger på rad, så en agent som svarer tomt én gang, ikke kaller ut noen. En modul som trekkes ut av en stengt port, glemmes ganske enkelt, og et dempet grensesnitt beholder modulen sin på siden, men gir aldri varsler.

Hver måling er også en enhetsmåling, én serie per port og lane, i enhetene siden viser: `oneuptime.monitor.snmp.transceiver.temperature` (°C), `oneuptime.monitor.snmp.transceiver.voltage` (V), `oneuptime.monitor.snmp.transceiver.bias.current` (mA), `oneuptime.monitor.snmp.transceiver.tx.power` og `oneuptime.monitor.snmp.transceiver.rx.power` (dBm), med attributtene `interfaceName`, `interfaceIndex` og `lane`. Et dashbord kan vise lyset på en lenke over måneder, og en målingsmonitor kan varsle om det.

En undersøkelse fra OneUptime AI av en hendelse eller et varsel fra en nettverksenhetsmonitor starter med optikken i portene det gjelder: fortsatt oppdaget eller ikke, hver måling mot enhetens terskler og mottatt effekt de siste ukene. AI-en kan også lese optikken på hvilken som helst enhet når du spør om den.

### Enhetsidentitet

Etter det første vellykkede walket leser OneUptime SNMPv2-systemgruppen og, der enheten støtter det, ENTITY-MIB, og fyller ut enhetens oppføring: systemnavn, beskrivelse, plassering, kontakt, oppetid, produsent, modell, serienummer og fastvareversjon. På FortiGate-, Juniper-, MikroTik- og Sophos-enheter leser én forespørsel til det ENTITY-MIB lar stå tomt, fra produsentens egen MIB. Produsentens enterprise-OID (`sysObjectID`) er enhetens fingeravtrykk: den navngir produsenten og velger den tilsvarende produsentmalen. De samme opplysningene vises i [inventaret](/docs/inventory/cmdb-sync#eiendelsattributter-for-nettverksenheter) sammen med alle de andre ressursene dine.

En enhet med bare ping beholder navnet og adressen du, eller en discovery-skanning, ga den. Det dens egen polling ikke har lest, henter den fra discovery:

- Systemnavnet, beskrivelsen, `sysObjectID`, plasseringen, kontakten, modellen, serienummeret, fastvaren og programvareversjonen som den siste [discovery-skanningen](#finn-enheter-med-en-nettverksskanning) av adressen leste over SNMP, og revers-DNS- og NetBIOS-navnene den fant.
- MAC-adressen, fra ARP-tabellen i en gjennomgått ruter på stedet, eller ellers fra den første Ethernet-porten som den skanningen leste.
- For en enhet som polles på et DNS-navn, adressen sonden slo opp navnet til.

Disse lagres ved siden av enhetens egne felter, skrives aldri inn i dem, og hver skanning, ruter-walk eller polling som leser en av dem på nytt, oppdaterer den. En skanning leser MAC-adressen, modellen, serienummeret, fastvaren og programvareversjonen til en vert med noen få forespørsler til etter systemgruppen, i høyst fem sekunder per vert. En vert som slutter å svare på dem, teller fortsatt som en vert som har svart, og det skanningen ikke kunne lese, beholder sin siste verdi. Enhetens oversikt og elementet i inventaret viser hvilken skanning, ruter eller sonde som leste hver verdi, og når. En verdi du har lagret på enheten, erstattes aldri. Når en skanning finner en annen maskin på enhetens adresse, for eksempel en DHCP-leie som har flyttet seg, sier oversikten det, og ingenting av det den skanningen leste der, brukes. Kolonnen **Vendor / Model** i listen **Enheter** viser produsenten som enhetens opplysninger gir, og listens filter **Leverandør** og kolonnens sortering finner hver enhet etter produsenten kolonnen viser, enten den er lagret på enheten, lest av pollingen eller en skanning, eller oppgitt av nettverkskontrolleren eller listen over oppdagede enheter.

En Meraki-svitsj, et Meraki-tilgangspunkt eller en Meraki-appliance gir verken serienummer eller fastvare over SNMP: når enheten polles direkte, svarer den på systemgruppen og grensesnittabellene, som gir modellen og MAC-adressen, og ikke noe mer. Når en [Meraki-tilkobling](/docs/monitor/network-traffic#cisco-meraki-uten-netflow) leser organisasjonen dens, henter enheten disse, og alt annet pollingen lar stå tomt, fra Meraki-dashbordet, og kortet **Inventar** nevner tilkoblingen i en rad **Meraki**.

For å lese en enhet på nytt nå trykker du på **Oppdater** på kortet **Inventar**. Sonden poller den innen et minutt, og Meraki-tilkoblingen leser organisasjonen på nytt. Kortet sier når den nye avlesningen er kommet inn, eller at sonden ikke nådde enheten. **Oppdater** finnes for dem som kan redigere nettverksenheter, på en enhet som en sonde poller eller som en Meraki-tilkobling beskriver. Når den nye avlesningen er kommet inn, viser også enhetens tilstand og kortet **Enhetsdetaljer** den. Hvis bare Meraki-dashbordet ennå ikke er lest tre minutter senere, sier kortet det, med en lenke til Meraki-tilkoblingen på nettverkets side **Trafikk**, der raden sier hvorfor.

## Finn enheter med en nettverksskanning

I stedet for å legge til enheter én om gangen kan du skanne et adresseområde fra en sonde og importere det som svarer.

```mermaid title="Fra en skanning til pollede enheter"
flowchart TB
    Scan["Discovery-skanning<br/>på en sonde"]
    Ping["Ping hver adresse<br/>i området"]
    Check{"Skannemetode?"}
    Read["Les hver verts navn og<br/>produsent via SNMP"]
    Found["Verter funnet"]
    Review["Review Results:<br/>velg og importer"]
    Rules["Automatiske importregler:<br/>importerer selv"]
    Devices["Enheter, pollet av<br/>skanningens sonde"]
    Scan --> Ping
    Ping --> Check
    Check -->|"SNMP"| Read
    Check -->|"ICMP"| Found
    Read --> Found
    Found --> Review
    Found --> Rules
    Review --> Devices
    Rules --> Devices
```

:::steps
### Åpne Oppdagelse
Gå til **Nettverk → Oppdagelse** og klikk på **Start skanning**. **Discover Devices** på Nettverk-**Oversikt** åpner det samme skjemaet.

### Si hva som skal skannes
Skriv området i **Skannemål**, kontroller **Sonde**, og velg **Skannemetode**: **ICMP (ping)**, som en ny skanning starter på, eller **SNMP**.

### Legg til påloggingsinformasjon å prøve
Bare en SNMP-skanning ber om påloggingsinformasjon: velger du **SNMP**, kommer trinnet **SNMP-påloggingsinformasjon** til, med settene med påloggingsinformasjon som skal prøves. En [ICMP-skanning](#icmp-skanninger) har ikke noe andre trinn, og **Start skanning** står på første side.

### Start skanningen
Klikk på **Start skanning**. Sonden skanner området og rapporterer hvor mange verter den skannet og hvor mange som svarte: hvor mange som svarte på SNMP, eller, ved en ICMP-skanning, hvor mange som svarte på ping. For å skanne området igjen senere klikker du på **Kjør igjen** på skanningen.

### Importer det den fant
Klikk på **Se gjennom resultater** på skanningen, velg vertene som skal importeres, og klikk på **Neste**. Velg hvor ofte de sjekkes og om hver får en monitor, og importer dem så; se [Import av det en skanning fant](#import-av-det-en-skanning-fant).
:::

| Felt | Beskrivelse | Påkrevd |
| --- | --- | --- |
| Skannemål | Adressene som skal skannes, i [CIDR- eller oktettområdenotasjon](#notasjon-for-skannemål). | Ja |
| Sonde | Sonden som kjører skanningen. Den må nå området direkte. På OneUptime Cloud må det være en av dine egne: OneUptimes sonder på internett kjører ikke skanninger. Et prosjekt med nøyaktig én egendefinert sonde starter med den. Et prosjekt uten egen sonde får beskjed om det, med **Legg til en sonde** ved siden av feltet. | Ja |
| Skannemetode | **ICMP (ping)** pinger hver adresse i området og viser det som svarer, uten påloggingsinformasjon: en [ICMP-skanning](#icmp-skanninger). **SNMP** pinger også og spør deretter hver vert som svarer om navn og produsent. En ny skanning starter på **ICMP (ping)**; **Rediger** endrer det senere, og skanningen kjører på nytt. | Ja |
| Påloggingsinformasjon som skal prøves | Det andre trinnet i en SNMP-skanning: settene med påloggingsinformasjon som skal prøves, i rekkefølge. Hver vert spørres med hvert sett til ett svarer, så legg til ett sett per gruppe enheter som deler versjon og community eller v3-bruker. **Legg til mer påloggingsinformasjon** legger til ett. | Når metoden er SNMP |

Foldet sammen under **Flere felt** på første trinn, for skanningene som trenger dem:

| Felt | Beskrivelse | Standard |
| --- | --- | --- |
| Navn | Hva skanningen er til, så du kan skille den fra andre skanninger. Listen viser skannemålet når dette står tomt. | Tomt |
| Slå opp Windows-navn (NetBIOS) | Spør hver vert som mangler SNMP-systemnavn, om NetBIOS-navnet, Windows-datamaskinnavnet, over UDP 137. Det navnet vinner over vertens omvendte DNS-navn. Bare private adresser og egendefinerte sonder; se [Slik får oppdagede enheter navn](#slik-får-oppdagede-enheter-navn). | På |
| Gi enheter navn etter det korte vertsnavnet | Gi importerte enheter navn etter første del av et fullt kvalifisert vertsnavn: `core-sw-01` i stedet for `core-sw-01.corp.example.com`. | Av |
| Gjenta denne skanningen | Kjør skanningen igjen med et intervall, **Intervall for ny skanning (minutter)**, på minst 15 minutter, for å holde discovery i gang; se [automatiske importregler](#importer-automatisk-med-automatiske-importregler). Verter som en gjentatt skanning finner, venter på gjennomgangen din med mindre en automatisk importregel treffer dem. Slått av viser skanningen **Ved behov** og kjører igjen hver gang du klikker på **Kjør igjen**. | Av |

### Notasjon for skannemål

Skannemålet tar to notasjoner, begge bare IPv4. CIDR er ett sammenhengende delnett:

```text
192.168.1.0/24
10.0.5.0/28
```

Nettverks- og kringkastingsadressene hoppes over, så et `/24` skanner 254 verter. `/31` og `/32` har ingen nettverks- eller kringkastingsadresse å hoppe over, så hver adresse i dem skannes.

I et oktettområde kan hvilken som helst av de fire oktettene være et inkluderende område `low-high` i stedet for ett tall:

```text
10.16-22.0-255.51-66
10.48-50.0-255.51-66
192.168.1.10-40
10.0.0.5
```

Hver adresse i resultatet skannes, og ingen behandles som en nettverks- eller kringkastingsadresse, fordi det ikke finnes noen prefikslengde å utlede den fra: `10.0.0.0-255` inkluderer `10.0.0.0` og `10.0.0.255`.

- Hver oktett er et tall fra 0 til 255, eller et område der den nedre grensen kommer først. `10.22-16.0.1` avvises som et omvendt område i stedet for å skanne ingenting i stillhet.
- En enkeltadresse (`10.0.0.5`) skanner nøyaktig den verten.
- Én skanning dekker høyst 32 768 adresser. Et større mål avvises når du lagrer skanningen: del det opp i flere skanninger, eller snevre inn områdene.

Mål kontrolleres når skanningen lagres, så en skrivefeil vises i skjemaet i stedet for minutter senere som en mislykket skanning.

Oktettområder finnes for nettverk som ikke er formet som CIDR-blokker. `10.16-22.0-255.51-66` skanner `.51` til `.66` i hvert `/24` fra `10.16` til `10.22`: 28 672 adresser. Skrevet i CIDR krever det 1 792 skanninger, og den minste CIDR-blokken som inneholder det (`10.16.0.0/13`), er 512k adresser, der 95 % ikke er verdt å undersøke.

### Hva en skanning importerer

Hver vert en skanning finner, importeres som en sondepollet enhet, med skanningens sonde tildelt og polling slått på, så den har en status fra første polling. Det som skiller vertene, er hva de har med seg:

- Verter som svarte på SNMP, importeres med adressen som svarte som vertsnavn, navnet valgt som beskrevet nedenfor, og påloggingsinformasjonen som svarte, så en v3-skanning importerer enheter som er klare for v3-walk og begynner å samle inn grensesnitt og inventar med en gang.
- Verter som svarte på ping, men ikke på SNMP — hver vert en [ICMP-skanning](#icmp-skanninger) finner, og vertene en SNMP-skanning ikke kunne identifisere — importeres uten påloggingsinformasjon. Sonden pinger dem etter tidsplanen deres; legg til påloggingsinformasjon senere, på enheten eller som en profil på den eller lokasjonen, så begynner den samme sonden også å walke dem.

En vert som allerede er registrert som enhet, er merket **Allerede lagt til** og importeres aldri to ganger. En vert knyttes til enheten skanningens sonde kjenner: en enhet den poller, ellers den eneste med adressen på en lokasjon der den poller enheter eller er standardsonde. Hver filial kan ha sin egen `10.0.0.5`, så en enhet på en annen lokasjon med samme adresse får ikke en vert til å vise **Allerede lagt til**. En sonde som ikke poller noe og ikke er standardsonde for noen lokasjon, knytter den til den eneste enheten i prosjektet med adressen. Når mer enn én enhet har adressen, sier vertens rad hvilken den er og hvorfor, eller hvorfor sonden ikke kan skille dem, med lenker til enhetene. Når sonden ikke kan se hvilken av to enheter med adressen den fant, viser verten **Allerede lagt til** og kan ikke velges: Gi riktig enhet monitoren sin fra enhetens egen side. Polling gir hver importert enhet en status; for å få vite når en går ned, gir du den en monitor: velg **Én monitor for hver enhet** når du importerer, eller la en [varslingspolicy](#varslingspolicyer) gi én til hver enhet den dekker. En registrert vert som allerede har en monitor, viser i stedet **Allerede overvåket** med en lenke til monitoren. En som ikke har noen monitor, kan velges igjen for å gi den en: importen gir enheten malens monitor og endrer ingenting annet ved den.

Når vertene du importerer, omfatter SNMP-verter, tilbyr trinnet **Overvåking** i importen bryteren **Bruk hver SNMP-verts produsentmal ved første polling (anbefalt)**, slått på som standard: hver importert SNMP-enhet får [produsentmalen](#produsentenes-helsemaler) som passer til det første walket rapporterer, helse-OID-ene og SNMP-tabellene, akkurat som enheter en automatisk importregel henter inn. En enhet der produsenten ikke har noen mal, blir stående som den er. Slå av bryteren for en batch som skal starte uten.

### Import av det en skanning fant

**Se gjennom resultater** åpner skanningens verter, de som er funnet så langt hvis den fortsatt kjører, i en dialog som importerer dem i tre trinn:

1. Trinnet **Velg enheter** viser hver vert under navnet enheten får, med adressen og produsenten; alle verter som ikke er lagt til ennå, er valgt fra start, og en vert som allerede er lagt til uten monitor, kan også velges for å gi den en: den viser da **Får en monitor**. Søk etter navn, DNS-navn, adresse eller produsent, eller skriv inn et subnett (`10.48.11.0/24`) eller et oktettområde (`10.48.11-12.0-255`) for å vise vertene i det. **Svar** (**SNMP** eller **Ingen SNMP**) og **Navn** (**Med navn** eller **Bare adresse**) snevrer inn listen ytterligere. Avmerkingsboksen over listen velger eller fjerner alle viste verter, på alle sider, og bare de valgte vertene listen viser, importeres.
2. Trinnet **Overvåking** spør med **Sjekk hvert** hvor ofte skanningens sonde sjekker enhetene, som blir hver enhets **Polling Interval (Minutes)**, og hvem som får vite det når en går ned. **Bare status** importerer dem med en status og uten monitor. **Én monitor for hver enhet** gir hver en monitor fra malen du velger under **Monitormal**: monitoren fra en nettverksenhetsmal leser enhetens spørringer, monitoren fra en Ping-, IP-, Port- eller NTP-mal sjekker enhetens egen adresse fra skanningens sonde etter malens plan, og monitoren fra en Nettsted-, API- eller SSL-sertifikatmal sjekker malens URL på samme måte, med hver enhets adresse som vert og med protokoll, port, sti og spørrestreng slik de er skrevet. Maler av andre typer kan ikke sjekke en enhet og vises ikke; **Administrer maler** åpner malene dine i en ny fane, og en mal du legger til der, står i listen når du kommer tilbake. Før importen viser trinnet hva hver av malens kontroller utløser: en hendelse, et varsel eller bare monitorens status. Kontrollene i en nettverksenhetsmal som leser et SNMP-walk, står under **Bare SNMP-enheter**, fordi verter som bare svarte på ping, pinges, men walkes ikke, før de har SNMP-påloggingsinformasjon; når alle vertene bare svarte på ping, samles de kontrollene på én linje. Malen **Network device alert pack (recommended)** tilbys først, og et prosjekt som ikke har den ennå, får den når du importerer. Sammendraget ved siden av valgene sier hva importen vil opprette, også hvor mange enheter abonnementet ditt ikke har plass til å overvåke, og teller enhetene som allerede er lagt til og får en monitor, atskilt fra de nye.
3. Trinnet **Importer** teller enheter og monitorer hver for seg, etter hvert som hver opprettes, finnes fra før eller mislykkes. Til slutt lenker det til det som ble opprettet, og viser under årsaken hver vert det ikke importerte, og hver enhet det importerte uten monitoren sin. Et nytt forsøk prøver bare de mislykkede vertene igjen og oppretter aldri noe to ganger. **Stopp importen** stopper etter verten som importeres nå, og beholder det som ble opprettet.

Importen kjører på serveren og handler på dine vegne: hver enhet og hver monitor opprettes med dine tillatelser, og det du ikke har lov til å opprette, vises med årsaken. Du kan lukke dialogen når som helst: skanningens rad viser hvor langt importen har kommet, og **Vis fremdrift** åpner den igjen. **Importer flere enheter** begynner på nytt med vertene som er igjen. Én import tar opptil 5 000 verter; importer en større skanning i deler, etter subnett eller etter hva vertene svarte på. Et prosjekts importer kjører én om gangen: en som bestilles mens en annen kjører, venter på den.

### Kjøre en skanning igjen

En skanning er ikke oppbrukt etter den første kjøringen. For å skanne det samme området igjen, for eksempel etter at nye enheter er installert, klikker du på **Kjør igjen** i raden til skanningen, under når den sist kjørte. Den samme skanningen kjører igjen med sitt eget mål, sin sonde, sin skannemetode og sin påloggingsinformasjon, så det opprettes ingen ny skanning: raden viser **I kø**, deretter **Skanner**, og resultatene fra den nye kjøringen erstatter de forrige etter hvert som de kommer. Enheter du allerede har importert, blir som de er. En skanning som ikke gjentas, viser **Ved behov** i listen og kjører hver gang du klikker på **Kjør igjen**.

**Kjør igjen** vises så snart en kjøring er over, fullført eller mislykket: så lenge en skanning står i kø eller kjører, står fremdriften der knappen ellers står, og en ny kjøring avvises. En kjøring avvises også så lenge sonden til skanningen ikke er koblet til OneUptime, slik at skanningen beholder de siste resultatene; start sonden, eller velg en annen sonde under **Rediger**. En skanning som gjentas, beholder tidsplanen sin: den gjentas like ofte som før, og neste kjøring regnes fra når denne er ferdig. Å kjøre en skanning krever tillatelse til å redigere oppdagelsesskanninger; raden viser hvem som kjørte den sist, og revisjonsloggene registrerer hver kjøring som vedkommendes. En API-nøkkel med den tillatelsen kan også kjøre en skanning, med `POST /api/network-device-discovery-scan/<scan ID>/run`.

### Slik får oppdagede enheter navn

En oppdaget vert får navn etter det første av disse den har:

1. SNMP-systemnavnet (`sysName`), navnet enheten rapporterer om seg selv. En plassholder som `localhost`, eller en IP-adresse, teller ikke.
2. NetBIOS-navnet, datamaskinnavnet en Windows- eller Samba-vert rapporterer om seg selv, når skanningen har **Slå opp Windows-navn (NetBIOS)** slått på. Det beholder store og små bokstaver slik verten rapporterer dem: `WB0024KDS03`.
3. Det omvendte DNS-navnet, PTR-oppføringen sonden slår opp etter skanningen.
4. IP-adressen.

Enhetens egne navn kommer først fordi det er navnene eierne bruker: en Windows-vert som heter `WB0024KDS03`, beholder det navnet også når den omvendte sonen kaller den `wb-0024-kds03.wbhq.com`. Det omvendte DNS-navnet beholdes også: **Se gjennom resultater** viser det ved siden av adressen, og enheten beholder det som sitt **DNS-navn**. NetBIOS kutter et datamaskinnavn til 15 tegn, så et NetBIOS-navn som er starten på et lengre omvendt DNS-navn (`WB-0024-KITCHEN` for `wb-0024-kitchen-display-03.wbhq.com`), viker for det omvendte DNS-navnet.

**Se gjennom resultater** viser navnet en enhet kommer til å få, og den får det samme navnet enten du importerer den der eller en [automatisk importregel](#importer-automatisk-med-automatiske-importregler) gjør det. Enhetens vertsnavn er alltid IP-adressen. Så lenge en enhets navn fortsatt er det discovery ga den, viser oversikten hvor navnet kom fra som **Navnekilde**.

**Gi enheter navn etter det korte vertsnavnet** kutter et fullt kvalifisert navn til den første etiketten: `core-sw-01.corp.example.com` importeres som `core-sw-01`. Det gjelder et omvendt DNS-navn og et `sysName` som er et fullt kvalifisert vertsnavn; alt annet (`Core Switch`, `ubuntu-22.04`, en IP-adresse) blir stående som det er. Det endrer bare hva enhetene heter, så det trengs ingen ny skanning: **Se gjennom resultater** og automatiske importregler bruker det neste gang de gir en vert navn, og enheter som allerede er importert, beholder navnene sine.

En enhet som er importert fra en vert med et omvendt DNS-navn, beholder hele navnet som sitt **DNS-navn**, enten skanningen bruker korte navn eller ikke. Det vises på enhetens oversikt, søket i listen **Enheter** finner det, og lokasjonstildelingsregler matcher vertsnavnmønstre mot det, så en regel `*.store-0660.corp.example.com` fortsetter å plassere en enhet som har mistet domenet i navnet. Et NetBIOS-navn lagres aldri som DNS Name: verten rapporterer det om seg selv, og det er ikke en DNS-oppføring.

> [!WARNING]
> Etikett- og eierregler matcher på enhetens navn. Et mønster som er skrevet for DNS-navn (`*.wbhq.com`) eller fulle navn (`*.corp.example.com`), treffer ikke en enhet som har sitt eget navn eller det korte navnet. Lokasjonstildelingsregler prøver også DNS Name, så de fortsetter å treffe.

For å korte ned enheter du allerede har importert, merker du dem i listen **Enheter** og bruker **Shorten Names to Hostname**. Bekreftelsen viser hvor mange enheter som får nytt navn, med eksempler. En enhet uten DNS Name beholder det fulle navnet som DNS Name, med mindre det navnet også er SNMP-systemnavnet eller er langt nok til å ha blitt kuttet ved import. En enhet hoppes over når en annen enhet allerede har det korte navnet, når to merkede enheter ville fått det samme korte navnet, eller når navnet er endret etter at du merket den. Lokasjonstildelingsregler kjøres på nytt for hver enhet som får nytt navn; etikett- og eierregler gjør ikke det, så bruk [Run Now](/docs/configuration/run-rules-now) på en regel som matcher enhetsnavn. Eksisterende Ping-monitorer beholder navnene sine, og målingsserier merket med enhetsnavnet starter en ny serie under det nye navnet.

:::details NetBIOS-navn: slik fungerer oppslaget
Windows- og Samba-verter har ofte ingen SNMP-agent, så uten dette vises de med et omvendt DNS-navn som eierne kanskje ikke bruker, eller med adressen. Med **Slå opp Windows-navn (NetBIOS)** slått på spør sonden etter skanningen hver vert som mangler SNMP-systemnavn, om NetBIOS-navnet, med en NBSTAT-forespørsel til UDP 137, verter uten omvendt DNS-navn først. Alternativet er slått på for nye skanninger og av for skanninger som ble opprettet før det fantes; å slå det på eller av beholder skanningens resultater og trer i kraft neste gang skanningen kjører. Det gjøres etter beste evne:

- Bare verter på private adresser (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`) og operatør-NAT-adresser (`100.64.0.0/10`) spørres. Offentlige adresser aldri.
- Globale sonder sender aldri forespørslene, uansett hva skanningen sier. Kjør skanningen fra en [egendefinert sonde](/docs/probe/custom-probe) inne i nettverket, og tillat UDP 137 fra sonden og svarene tilbake.
- Navnet beholder store og små bokstaver slik verten rapporterer dem (`FILESRV01`), og brukes bare når det er 1 til 15 tegn, en gyldig vertsnavnetikett og inneholder en bokstav.
- Oppslaget spør høyst 2 000 verter per skanning og legger til opptil omtrent ett minutt på slutten av skanningen. En egendefinert sonde kan øke antallet verter med `PROBE_DISCOVERY_NETBIOS_MAX_HOSTS`. Når grensen eller tidsgrensen stopper det før tiden, sier skanningens statusmelding hvor mange verter som ikke ble spurt, og en vert som ikke svarer, beholder det omvendte DNS-navnet, eller adressen, som navn.
- NBSTAT-forespørsler til mange verter kan utløse regler for inntrengingsdeteksjon. Slå av alternativet for skanninger av nettverk der det betyr noe, eller si fra til sikkerhetsteamet ditt først.
:::

:::details Når en vert ikke har noe navn
En vert som vises med adressen i **Se gjennom resultater**, viser **Fant ikke noe navn** og en (i) ved siden av. Hold pekeren over (i), eller gi den fokus, for å se hva hver måte å gi den navn på ga:

- SNMP: skanningen sjekket ikke SNMP, verten svarte ikke, eller den svarte uten systemnavn eller med et som ikke kan være et navn, som `localhost` eller en IP-adresse.
- NetBIOS: alternativet er slått av for skanningen, skanningen kjørte på en global sonde, adressen ble ikke spurt (en offentlig adresse, eller verts- eller tidsgrensen ble nådd), eller verten svarte ikke på UDP 137.
- Omvendt DNS: sondens DNS-server har ingen PTR-oppføring for adressen, returnerte en som ikke er et gyldig vertsnavn, svarte ikke i tide, feilet (SERVFAIL), avviste forespørselen eller kunne ikke nås; eller adressen ble aldri slått opp, fordi skanningen gikk tom for tid til navneoppslag eller DNS-serveren ikke svarte i det hele tatt.

Sonden slår opp navn gjennom sine egne DNS-servere, de i `/etc/resolv.conf` der den kjører: vertens for de medfølgende Docker Compose-sondene, klyngens DNS for en sonde i Kubernetes. Det er kanskje ikke de serverne arbeidsstasjonen din spør, så når en vert du vet har en PTR-oppføring, ikke viser noen, kjør `oneuptime lookup <address>` [inne i sondens container eller pod](/docs/probe/custom-probe#test-fra-innsiden-av-sonden) for å se hva hver av DNS-serverne til sonden svarer. Et oppslag som får tidsavbrudd eller feiler, prøves på nytt én gang så lenge skanningens tid til navneoppslag varer, der hver konfigurerte navneserver spørres etter tur (opptil tre), og bare den første navneserverens "ingen PTR-oppføring" er endelig. Når oppslag fortsetter å feile, sier skanningens statusmelding for hvor mange verter, og en ny skanning prøver igjen. Navn i sondens `/etc/hosts` brukes før DNS spørres.
:::

:::details Bedre navn funnet senere
En skanning finner ikke alltid en verts beste navn første gang. Delresultatene en skanning som pågår laster opp, har ingen navn, fordi omvendte DNS- og NetBIOS-navn slås opp én gang, etter skanningen, så en vert som importeres fra dem — av en automatisk importregel, eller fra **Se gjennom resultater** mens skanningen fortsatt pågår — får først navn etter IP-adressen. Et NetBIOS-svar kan gå tapt, og en vert kan få en SNMP-agent etter at den er importert.

Derfor husker en enhet som discovery har gitt navn, hvor navnet kom fra. Når en fullført skanning av adressen finner et bedre navn — SNMP-systemnavnet eller NetBIOS-navnet i stedet for det omvendte DNS-navnet, et hvilket som helst navn i stedet for IP-adressen — får enheten nytt navn etter navnet en import ville gitt den nå, og DNS Name fylles ut hvis den ikke har et. Hvis en annen enhet allerede har det navnet, får enheten navnet med adressen i parentes (`FILESRV01 (10.0.0.5)`), og hvis også det er tatt, beholder den navnet sitt. En skanning endrer bare enheten som skanningens sonde kjenner på adressen, altså den som får en vert til å vise **Allerede lagt til**: en enhet på en annen lokasjon med samme adresse beholder navnet og opplysningene sine, og når sonden ikke kan si hvilken av flere enheter den fant, endres ingen av dem.

Et navn blir bare bedre: en enhet beholder navnet når DNS-oppføringen endres, eller når en senere skanning ikke får noe NetBIOS-svar. En enhet med et DNS-navn får bare nytt navn av en skanning som finner det samme DNS-navnet på adressen, så når adressen nå tilhører en annen maskin (en DHCP-leie som har flyttet seg, for eksempel), tar ikke enheten den maskinens navn. En enhet du har gitt nytt navn — på siden Innstillinger, gjennom API-et eller med **Shorten Names to Hostname** — får aldri nytt navn av en skanning, og det samme gjelder en enhet som en [navneregel](#gi-enheter-navn-etter-navnekonvensjonen-din) har gitt navn. Enheter som ble importert før discovery registrerte hvor navn kom fra, beholder navnene sine, unntatt en som en skanning som fortsatt pågår, importerte med IP-adressen; den får nytt navn når skanningen er fullført.
:::

### Gi enheter navn etter navnekonvensjonen din

Når enhetene dine følger en navnekonvensjon du har bestemt selv — `UN1216MNUPLR01` er menyspilleren i avdeling 1216 — skriver du den ned som **navneregler** under **Nettverk → Regler → Navneregler**, og da gir discovery enhetene navn etter den i stedet for etter det den finner. En regel sier hvilke enheter (et IP-område, det oppdagede navnet, MAC-adressen, produsenten og lokasjonen, med de samme betingelsene som i alle nettverksregler) og hva de heter: et **navnemønster**, tekst der delene som varierer fra enhet til enhet, står i krøllparenteser.

| Plassholder | Erstattes av | Eksempel |
| --- | --- | --- |
| `{site.code}` | **Lokasjonskode** for enhetens lokasjon (angi den i lokasjonens innstillinger) | `1216` |
| `{site}` | Navnet på enhetens lokasjon | `Unit 1216` |
| `{discoveredName}` | Navnet discovery fant, som beskrevet ovenfor | `dmb-5` |
| `{ip}`, `{ip.1}` … `{ip.4}` | IP-adressen, eller en av de fire delene i den | `51` |
| `{mac}` | MAC-adressen, 12 sifre og bokstaver | `00050BB07FFC` |
| `{vendor}` | Hvem som har laget enheten | `SICOM Systems` |
| `{lookup}` | Verdien regelens oppslagstabell gir enheten | `MNUPLR01` |
| `{n}`, `{nn}`, `{nnn}` | Det laveste tallet som gjør navnet unikt: `1`, `01`, `001` | `01` |

En plassholder kan følges av filtre, det ene etter det andre: `upper`, `lower`, `first:N`, `last:N`, `digits` og `nospaces`. `{vendor|first:3|upper}` er `SIC`, og `{site|digits}` er `1216` for en lokasjon som heter "Unit 1216". Regelskjemaet tilbyr hver plassholder som en knapp og gir en eksempelenhet navn mens du skriver.

Noen konvensjoner er en tabell heller enn en formel: i hver avdelings subnett er enheten på `.51` menyspilleren `MNUPLR01`, og den på `.151` den venstre skjermen `MNUSCR01`. Åpne **Oppslagstabell** i regelens trinn **Navn**, velg hva tabellen slår opp etter — den siste delen av IP-adressen, IP-adressen, MAC-adressen eller det oppdagede navnet — og skriv inn radene, lim inn to kolonner fra et regneark, eller importer en CSV-fil (**Eksporter CSV** lagrer den som fil igjen). Da gir `UN{site.code}{lookup}` menytavlene i alle avdelinger navn med én regel.

Reglene prøves fra toppen av listen, og du drar dem for å endre rekkefølgen. Den første aktiverte regelen som treffer en enhet, og som har alle verdiene mønsteret trenger, gir den navn. En enhet en regel ikke kan gi navn — lokasjonen har ingen kode, adressen har ingen rad i oppslagstabellen — overlates til neste regel. Enhetsnavn er unike i et prosjekt, så et mønster med et tall tar det laveste tallet som fortsatt er ledig — `UN{site.code}DRTPLR{nn}` teller fra `01` i hver avdeling — og et mønster uten tall der en annen enhet allerede har navnet, lar enheten beholde det oppdagede navnet.

Regler gir en enhet navn når den importeres: fra **Se gjennom resultater**, fra **Oppdagede enheter** med **Legg til i overvåking**, og av automatiske importregler. **Se gjennom resultater** viser under hver vert navnet enheten blir opprettet med — **Får navnet** `UN1216DRTPLR02` — eller hvorfor en regel ikke kan gi den navn, og **Legg til i overvåking** viser navnene på samme måte. En enhet en regel gir navn, beholder navnet discovery fant, som sitt **Oppdaget navn**, og opprettes i lokasjonen lokasjonstildelingsreglene gir den, så navnet og lokasjonen alltid stemmer overens. En senere skanning gir den aldri nytt navn, selv når den finner et bedre navn. En enhet som fortsatt har navnet discovery ga den, for eksempel en som ble importert under IP-adressen sin mens skanningen fortsatt pågikk, får navn av reglene når en fullført skanning finner et bedre navn til den.

For å få enhetene du allerede har, i tråd med reglene, trykker du på **Bruk på eksisterende enheter** på siden Navneregler, eller merker enheter i listen **Enheter** og bruker **Bruk navneregler**. Ingenting får nytt navn før du bekrefter: forhåndsvisningen viser hver enhet med et navn som ikke følger reglene, med navnet den ville fått, og enhetene en regel ennå ikke kan gi navn, med årsaken, og teller enhetene som allerede følger dem. Enheter som discovery eller en regel har gitt navn, er krysset av; enheter som noen har skrevet inn navnet på, vises uten kryss, så et navn en person har valgt, endres bare når du krysser det av. En enhet som allerede har et tall fra mønsteret sitt, beholder det tallet. Å bruke reglene krever tillatelse til å redigere navnereglene og til å redigere alle nettverksenheter i prosjektet.

### Importer automatisk med automatiske importregler

Å gå gjennom hver skanning for hånd skalerer ikke forbi de første delnettene. **Nettverk → Regler → Regler for automatisk import** er der du skriver ned importen én gang: en regel sier hvilke oppdagede verter den gjør krav på (et IP-område, og valgfrie mønstre for systemnavn, beskrivelse og `sysObjectID`) og eventuelt hvilken monitormal og hvilken [OID Collection Template](#maler-for-oid-innsamling) enhetene den importerer, får. Monitoren fra en nettverksenhetsmal leser hver enhets spørringer, monitoren fra en Ping-, IP-, Port- eller NTP-mal sjekker hver enhets egen adresse, og monitoren fra en Nettsted-, API- eller SSL-sertifikatmal sjekker malens URL med hver enhets adresse som vert. En enhet prosjektet allerede har, får også malens monitor, med mindre den allerede har en: en monitor fra den samme malen, eller en av samme type som sjekker det samme, som er laget for den, er knyttet til den, er bundet til den eller overvåker den. En monitor av en annen type, eller en nettverksenhetsmonitor fra en annen mal eller uten mal, hindrer det aldri, så en enhet får aldri den samme monitoren to ganger, og går aldri glipp av den regelen gir. En monitor som regelen har opprettet, teller fortsatt etter at noen har flyttet den til en annen mal eller koblet den fra, så regelen oppretter den aldri på nytt. En regel som er merket som unntak, gjør ikke krav på noe og nedlegger veto mot de andre: slik skjæres skrivere og telefoner ut av en bred delnettsregel.

Peker du en regel mot en annen mal av samme slag, tilbyr skjemaet først å flytte enhetenes monitorer dit, og det er det anbefalte valget. Regelens andre endringer lagres med en gang, monitorene flyttes på serveren, og hver beholder navnet, historikken, etikettene, eierne og hendelsene sine, og regelen bruker den nye malen når hver eneste av dem er på den, så den aldri gir en enhet en monitor til. Siden viser fremdriften til flyttingen, med **Stopp** og **Prøv på nytt**. **Lagre uten å flytte** peker regelen mot den nye malen med en gang og lar monitorene være som de er: hver enhet beholder monitoren sin og får den nye malens ved siden av.

I en regel bestemmer **Sjekk hvert** hvor ofte skanningens sonde poller hver enhet regelen importerer, slik **Sjekk hvert** gjør når du importerer fra **Se gjennom resultater**; tomt er det hvert 5. minutt. En regel med **Ta med verter med bare ping** slått på importerer også verter som bare svarte på ping, blant dem hver vert en [ICMP-skanning](#icmp-skanninger) finner, og gir også dem monitormalen sin: sonden pinger dem, så malens kontroller av om en enhet er oppe, og av trapene den sender, virker for dem med en gang, og kontrollene som leser et SNMP-walk, så snart enheten har påloggingsinformasjon.

Regler har ingen egen tidsplan og trenger ingen. Aktiverte regler kjører av seg selv mot hver skannings resultater etter hvert som de kommer, inkludert delresultatene en lang skanning laster opp mens den fortsatt pågår, så verter importeres innen ett minutt etter at de er funnet i stedet for på slutten av området. Slå på **Gjenta denne skanningen** på en discovery-skanning, så blir paret en fast ordning: skanningen skanner området sitt på nytt med intervallet ditt, og hver nye vert den finner, importeres uten at noen trykker på noe.

Å lagre en regel bruker den også på resultater prosjektet allerede har: en regel du skriver eller aktiverer i dag, når verter som er oppdaget de siste 24 timene, innen omtrent ett minutt, så en regel som skrives etter en skanning, blir ikke stående og vente på at skanningen kjører igjen. Eldre resultater får være, fordi å importere et miljø som ble oppdaget forrige måned, er en beslutning, ikke en bieffekt av å lagre en regel. For å importere det et område inneholder i dag, klikker du på **Kjør igjen** på skanningen: de nye resultatene er ferske, og reglene importerer dem innen ett minutt etter at de kommer. For å importere de gamle resultatene slik de er, bruker du de to knappene på en regel, som når hver skanning i prosjektet, uansett hvor gammel:

- **Prøvekjøring** vurderer hver fullførte skanning og rapporterer hva regelen ville importert og overvåket. Ingenting skrives, så det er den trygge måten å se hva en regel ville gjort krav på før du aktiverer den i et miljø i drift. En deaktivert regel kan prøvekjøres; bare en ekte kjøring krever at den er aktivert, og derfor starter en regel som opprettes i dashbordet, med **Aktivert** slått av: gjør en prøvekjøring, og slå den deretter på.
- **Kjør regel** gjør den samme vurderingen og utfører importen.

**Hvem kan kjøre en regel.** En kjøring når hver skanning i prosjektet, så å trykke på **Prøvekjøring** eller **Kjør regel** krever tillatelser som når hele prosjektet: tillatelse til å redigere regelen, til å opprette nettverksenheter og - når regelen har en monitormal - til å opprette monitorer, hver med omfang over alle ressursene i prosjektet. En tillatelse som er begrenset til etiketter eller til egne enheter, er ikke nok, og en teamblokkering med etiketter på å opprette enheter eller monitorer avviser kjøringen. **Kjør nå** for en lokasjonstildelingsregel eller en regel for enhetsetiketter krever tillatelse til å redigere regelen og til å redigere nettverksenheter, med omfang over hele prosjektet på samme måte (se [Kjør regler på eksisterende ressurser](/docs/configuration/run-rules-now#før-du-begynner), som navngir hver tillatelse).

Store miljøer importeres i avmålte batcher. Å opprette en enhet eller en monitor kjører hele pipelinen — lokasjonstildeling, eiere, etiketter og, for monitorer, abonnementet, statusen og arbeidet med statussider — så en kjøring oppretter noen hundre av hver om gangen i stedet for titusener på én gang. Ett trykk på **Kjør regel** driver så mange batcher som miljøet trenger og rapporterer totalen, så en skanning av 900 rutere er ett trykk. Hvis en kjøring stopper med arbeid igjen, sier rapporten nøyaktig hvor mye ("Stopped at the run cap with 409 active monitors still to create"), og å trykke på knappen igjen fortsetter: verter som allerede er importert og monitorer som allerede er opprettet, hoppes over, så å kjøre igjen legger aldri til to ganger.

Enheter og monitorer er separat arbeid med separate grenser: en regel som får en monitormal etter at enhetene dens er importert, oppretter ingen enheter i det hele tatt, bare monitorer, og rapporten dens sier det.

### ICMP-skanninger

Med **ICMP (ping)** som **Skannemetode**, som en ny skanning starter på, er skanningen en enkel ICMP-skanning: den pinger hver adresse i området, rapporterer de som svarte, og sender ingen SNMP-pakker i det hele tatt. Skjemaet har ikke noe trinn for SNMP-påloggingsinformasjon, så det er én side med **Start skanning** på, og ingen versjon, community string eller v3-pålogging etterspørres eller lagres på skanningen.

Du kan endre metoden senere, under skanningens **Rediger**. En endret metode kjører skanningen på nytt: vertene den siste kjøringen fant, fjernes, og enheter du allerede har importert, forblir som de er.

Bruk en når:

- Du ikke har SNMP-påloggingsinformasjon for området: et laboratorium, en leietakers nettverk, et delnett du har arvet. En ICMP-skanning forteller deg hva som er i live der uten at du først må gjette en community string.
- Du vil ha en inventarskanning heller enn en identitetssjekk: hva som svarer i dette området, ikke hvilken modell det er. Den er også den raskeste av de to, fordi den hopper over SNMP-forespørselen og tidsavbruddet per vert på verter som svarer på ping, men ikke vil snakke SNMP med deg.

To ting å vite før du kjører en:

- Sonden trenger et kjøremiljø som tillater ICMP. Skanningen pinger med `fping`, én prosess for tusenvis av adresser, og gir hver adresse de to ekkoene med et sekunds mellomrom som `ping` ville gitt den. Når `fping` mangler eller feiler, kjører den i stedet operativsystemets `ping` én gang per adresse, noe som koster sonden mer CPU. Begge trenger kapabiliteten `NET_RAW` eller en `net.ipv4.ping_group_range` som omfatter sondens bruker (`fping` fra versjon 5.2). OneUptimes egne utrullinger har det ene eller det andre: `docker-compose.base.yml` legger til kapabiliteten, Helm-chartet setter området, og sondens image har begge programmene. En feil her betyr som regel at en herdet Kubernetes-`securityContext` hindrer sonden i å pinge, eller at et egendefinert sonde-image har utelatt både `fping` og `ping`. En ICMP-skanning har da ingenting annet å prøve, så den feiler med en melding som sier det, i stedet for å rapportere et tomt område. Hvis ping slutter å virke underveis, beholder skanningen vertene den allerede har bekreftet, og sier at området ikke ble ferdig sjekket.
- Alt den finner, importeres som en sondepollet enhet uten påloggingsinformasjon, som skanningens sonde pinger fra første polling. Legg til påloggingsinformasjon, på enheten eller som en profil på den eller lokasjonen, når du har den, så begynner sonden også å walke enheten.

En ICMP-skanning finner bare verter som svarer på ICMP-ekko. Verter som forkaster ping (Windows-verter som standard, og ofte administrasjons-VLAN-er), forblir usynlige for den selv når de svarer på SNMP. En SNMP-skanning dekker det tilfellet: når pingrunden ikke finner noen som svarer på SNMP i det hele tatt, går den tilbake og spør også de tause adressene via SNMP. Så hvis du forventer administrerte enheter i et område og en ICMP-skanning kommer tilbake tom, bytter du **Skannemetode** til **SNMP**.

## Varsling

Polling gir deg status, inventar og diagrammer. Hendelser, varsler og utkallinger trenger en monitor, og det finnes to måter å få en på: en varslingspolicy som holder en monitor på hver enhet i et sett, eller en monitor du oppretter for én enhet.

### Varslingspolicyer

**Nettverk → Innstillinger → Varslingspolicyer** er der en flåtes varsling skrives ned én gang. En policy sier hvilke enheter (et omfang av lokasjoner, enhetsroller og etiketter) og hva de varsler om (en monitormal for nettverksenheter), så "hver lagersvitsj oppretter en hendelse når den blir utilgjengelig" er én rad i stedet for to hundre monitorer.

```mermaid title="Hva en varslingspolicy vedlikeholder"
flowchart TB
    Scope["Omfang: lokasjoner, roller<br/>og etiketter"]
    Template["Monitormal for<br/>nettverksenheter"]
    Match["Hver sondepollet enhet<br/>som passer omfanget"]
    Monitors["Én monitor per enhet,<br/>med navn etter den"]
    Alerts["Hendelser og varsler"]
    Scope --> Match
    Match --> Monitors
    Template --> Monitors
    Monitors -->|"Kriterium oppfylt"| Alerts
```

OneUptime holder deretter én nettverksenhetsmonitor per enhet som passer, laget fra malen, etter hvert som enheter legges til, flyttes mellom lokasjoner, får nye etiketter, arkiveres og fjernes; svitsj nummer to hundre og én er dekket i det øyeblikket den oppdages. En endring på noen få enheter brukes med en gang, og en runde hvert femte minutt tar inn større endringer, som å flytte tusen enheter til en lokasjon.

- **Omfang** er OG på tvers av typer og ELLER innenfor en type: en enhet må passe lokasjonene og rollene og etikettene, der "på lokasjon A eller lokasjon B" oppfylles av hvilken som helst av dem. En tom type passer alt, så en policy med hver type tom dekker hver enhet i prosjektet, og tabellen viser **Alle enheter** ved siden av den.
- Bare sondepollede enheter som har en sonde, dekkes. En enhet med overstyringen med bundet monitor har allerede sin egen monitor, og en arkivert enhet holdes utenfor.
- Opprettede monitorer får navn etter enheten og holdes i takt med malen: rediger malens kriterier, så følger hver monitor etter; rediger en opprettet monitor for hånd, så overskriver neste synkronisering den. Å deaktivere en policy setter monitorene i hvile uten å slette dem; å slette en policy sletter monitorene den har opprettet.
- Det noen slår på eller av for hånd, forblir slik. En opprettet monitor som noen har slått av, forblir av til noen slår den på igjen, uansett hva som endres i policyen eller på enheten: å aktivere en deaktivert policy igjen slår bare på monitorene som deaktiveringen slo av. En monitor som noen slår på mens policyen er deaktivert, fortsetter å kjøre.
- En opprettet monitor som noen flytter til en annen mal, eller kobler fra policyens mal, er deres fra da av: policyen slipper den, erstatter eller sletter den aldri, og gir ikke enheten dens noen annen monitor. Se [Monitormaler](/docs/monitor/monitor-templates).
- Peker du en policy mot en annen mal, flyttes monitorene dens dit i stedet for å erstattes. Før den lagrer, sier skjemaet hvor mange monitorer som flyttes: hver får kriteriene, intervallet og sondeenigheten til den nye malen, beholder navnet, historikken, etikettene, eierne og hendelsene sine, og hører fortsatt til policyen. Flyttingen kjører på serveren med fremdriften på siden, og en monitor som noen har flyttet eller koblet fra i mellomtiden, forblir slik de valgte.
- En mal kan bare stå bak én policy, og kan ikke samtidig velges av en automatisk importregel, fordi en opprettet monitor tilhører én enhet og én mal. Skjemaet avviser de valgene med en setning. En policy overlever malen sin: den beholder navn og omfang, oppretter ingenting før en annen mal velges, og vises uten mal i tabellen.

> [!IMPORTANT]
> Hver monitor en policy oppretter, teller mot abonnementet ditt. En policy over et stort miljø er mange monitorer fra én lagring, så bekreftelsen av den anbefalte policyen oppgir prosjektets antall enheter før den oppretter noe.

Tabellens kolonne **Covered Devices** viser **Ikke telt ennå** frem til policyens første synkronisering, og **Siste synkronisering** sier når den var, eller hvorfor den feilet.

Når det ikke finnes noen policyer ennå, tilbyr siden **Create the recommended policy**: en monitormal **Network device alert pack (recommended)**, som bærer den [anbefalte varslingspakken](#anbefalt-varslingspakke), og en policy **Alert on every device** som bruker den på hele prosjektet. Malen finnes igjen via en markør i beskrivelsen, så handlingen oppretter aldri en ekstra kopi, og det er en monitormal du også kan bruke til monitorer du oppretter selv. Snevre inn policyens omfang etterpå hvis hele prosjektet er for mye.

### Én enhet om gangen

Åpne enhetens side og klikk på **Opprett monitor** på kortet **Monitors alerting on this device**. Monitorskjemaet åpner med typen Nettverksenhet og enheten valgt, og den [anbefalte varslingspakken](#anbefalt-varslingspakke) fylt ut: gå gjennom den, sett alvorlighetsgrader og vaktpolicyer, og lagre.

De fleste svitsjer, rutere, brannmurer og skrivere har også et nettgrensesnitt på sin egen adresse. **Overvåk nettgrensesnitt**, på det samme kortet, åpner en **Nettsted**-monitor for det: `https://` på enhetens adresse, med **Tillat selvsignerte sertifikater** slått på, siden en enhets nettgrensesnitt nesten alltid har et, kontrollert fra enhetens egen sonde og med navn etter enheten. Endre URL-en hvis grensesnittet svarer på `http`, på en annen port eller under en sti, og lagre deretter. Kortet viser monitoren så lenge navnet inneholder enhetens navn og URL-en er på enhetens adresse; den endrer ikke enhetens status.

For å opprette en fra **Monitorer** i stedet:

1. Gå til **Monitorer** og klikk på **Opprett monitor**.
2. Velg **Nettverksenhet** som monitortype.
3. Velg nettverksenheten det skal varsles om. Alt om innsamling av data — vertsnavn, påloggingsinformasjon, tidsplan, grensesnittwalks, helse-OID-er — kommer fra enheten; monitoren velger bare hva det skal varsles om, gjennom kriteriene sine.

En nettverksenhetsmonitor har ikke noe eget intervall: den vurderes hver gang enhetens pollingresultater kommer inn, og hver gang en trap fra enheten kommer inn.

Når pollingen stopper, vurderes monitoren likevel. Når en enhet har gått tre pollingintervaller, og minst ti minutter, uten polling, vurderes monitorene dens én gang, hver gang pollingen stopper, som en polling som ikke nådde den (en sjekk kjører hvert femte minutt): et kriterium som treffer at **SNMP-enhet er tilkoblet** eller **Enhet er tilgjengelig (ICMP)** er False, for eksempel **Device unreachable**, utløses, og hendelsen sier hvorfor ingen polling kom, for eksempel at sonden er nede eller at enheten ikke har noen sonde. En enhet med polling slått av, eller med [overstyringen med bundet monitor](#overstyringen-med-bundet-monitor), blir latt være. Neste polling vurderer monitoren som vanlig. En sonde som er på etterskudd, er likevel ikke en enhet som er nede: den poller enhetene som har ventet lengst, først, og resten venter på tur, så mens en enhets sonde er tilkoblet og på etterskudd, kan enheten gå så mye lenger uten polling som sonden er på etterskudd, pluss fem minutter. Er sonden 20 minutter på etterskudd, har en enhet som polles hvert 5. minutt, 40 minutter. Inntil da beholder monitorene statusen fra sin siste polling og tilkaller ingen, og pollingen som når enheten, vurderer dem, så en enhet som er nede, åpner hendelsen sin først da. En enhet som går lenger uten polling enn sondens etterslep forklarer, vurderes som utilgjengelig, og hendelsen sier at etterslepet ikke forklarer ventetiden. Første gang en sonde holder tilbake monitorene til enhetene sine mens den er på etterskudd, får eierne dens, eller Prosjekteierne hvis den ikke har noen eiere, beskjed én gang, som når den mister forbindelsen, med hvor langt på etterskudd den er og hvor mange av enhetene dens som venter. Bruk en sondestatusmonitor for å tilkalle noen hver gang en sonde kommer på etterskudd. En sonde som har mistet forbindelsen, er ikke på etterskudd: enhetene dens vurderes som utilgjengelige etter tre pollingintervaller, som ovenfor.

En monitor du lager for en enhet, er knyttet til den: en du oppretter fra kortet, og en du oppretter fra **Monitorer** på adressen til en enhet som sondene dens kjenner, funnet slik vertene i en skanning finnes: en enhet de poller, ellers den eneste med adressen på en lokasjon der de poller enheter eller er standardsonde. Sonder som ikke poller noe og ikke er standardsonde for noen lokasjon, knytter den bare til en enhet uten lokasjon som er den eneste i prosjektet med adressen, så en monitor aldri knyttes til en enhet på en annen lokasjon på gjetting. I alle andre tilfeller velger du enheten under **Nettverksenhet** i skjemaets **Flere felt**, eller endrer den senere på monitorens kort **Detaljer**. **Legg til eksisterende monitor**, på enhetens kort, knytter en monitor du har laget tidligere, til enheten. En knyttet monitor vises på enhetens sider, det den utløser, knyttes til enheten, og en import eller en regel for automatisk import teller den med, så enheten aldri får en ny monitor av samme slag. **Fjern**, på raden til en knyttet monitor, fjerner koblingen når du bekrefter: Den vises ikke lenger på enheten, det den utløser fra da av, knyttes ikke til enheten, og importer og regler for automatisk import slutter å telle den med. Selve monitoren fortsetter å sjekke, uendret. En monitor som enheten viser av en annen grunn, for eksempel en som en import har laget for den, eller monitoren enheten er bundet til, har ingen **Fjern**. Når sondene til en monitor endres, finner OneUptime koblingen dens på nytt på samme måte. En monitor som ikke er knyttet til noen enhet, knyttes til enheten sondene dens nå ser. En kobling OneUptime har laget, flyttes til den enheten eller fjernes når de ikke ser noen eller ikke kan skille to. En kobling du selv har laget eller fjernet, blir slik du lot den være, og det samme gjør en kobling fra før OneUptime begynte å registrere hvem som laget den. Hver endring noteres i monitorens feed. Under enhetens egne monitorer viser kortet monitorene som sjekker adressen, men ikke er knyttet til noen enhet. **Legg til** knytter en monitor der sondene ser denne enheten. En monitor der sondene ikke kan skille enheten fra en annen enhet med adressen, eller ikke poller noen enhet og ikke er standardsonde for noen lokasjon, sier hvorfor og nevner de andre enhetene: Hvis den sjekker denne enheten, knytter du den med **Legg til eksisterende monitor**.

### En enhets hendelser og varsler

En hendelse eller et varsel kan handle om en nettverksenhet. Velg enheten under **Andre berørte ressurser** når du erklærer en hendelse eller oppretter et varsel, eller la en monitor knytte den til: det en monitor utløser, knyttes til enheten den rapporterer om — enheten en nettverksenhetsmonitor overvåker, enheten monitoren er bundet til, enheten en discovery-import opprettet monitoren for, og enheten en monitor du har laget, er knyttet til.

Enhetens sider **Hendelser** og **Varsler**, under **Aktivitet** i menyen, viser det som er knyttet til den, og menyen og enhetens oversikt teller de åpne. **Erklær hendelse** og **Opprett varsel** på de sidene starter med enheten valgt.

### Standardverdier for egendefinerte felt

Hvis prosjektet ditt definerer egendefinerte monitorfelt — produsent, konfigurasjonselement, ansvarlig tjeneste, hva enn CMDB-en din trenger — kan en monitormal fylle dem ut. Åpne malen fra **Monitorer → Innstillinger → Maler** og angi **Standardverdier for egendefinerte felt**.

Hver monitor som deretter lages fra den malen, får de verdiene med seg: de du oppretter med **Opprett monitor fra mal**, og de en automatisk importregel eller en varslingspolicy oppretter når en [discovery-skanning](#finn-enheter-med-en-nettverksskanning) henter inn tusen enheter på én gang.

- Et felt som står tomt i malen, er ikke en standardverdi: hver monitor fortsetter å fylle det ut selv, så en mal kan sette produsenten for en hel svitsjflåte mens konfigurasjonselementet forblir per enhet.
- Standardverdier gjelder når en monitor opprettes, ikke for monitorer som allerede finnes. **Synkroniser egendefinerte felt til tilknyttede monitorer**, på det samme kortet, skyver dem ut til de eksisterende monitorene. Den overskriver feltene malen setter, inkludert verdier som er skrevet inn for hånd, og bekreftelsen navngir de feltene først; felt malen lar stå tomme, røres aldri.

En vanlig **Synkroniser fra mal** lar egendefinerte felt være: å skyve ut kriterier eller et intervall skriver aldri om verdiene på monitorene dine.

## Overvåkingskriterier

Kriterier sjekker hvert pollingresultat og hver trap, og oppretter hendelser eller varsler.

### Tilgjengelige filtertyper

| Filtertype | Hva den sjekker | Ved en polling med bare ping |
| --- | --- | --- |
| SNMP Device Is Online | Om enheten kan nås, via ping eller SNMP: den samme avgjørelsen som statusen. Til tross for navnet er en enhet som svarer på ping, online mens SNMP feiler. | Vurderes |
| Device Is Reachable (ICMP) | Om enheten svarte på sondens ping ved denne pollingen, uansett hva SNMP gjorde. | Vurderes |
| ICMP Response Time (in ms) | Den gjennomsnittlige tur-returen for pollingens ping. Ingen avgjørelse ved en polling der pingen ikke fikk noe ekko tilbake. | Vurderes |
| ICMP Packet Loss (in %) | Andelen av pingens ekkoer som enheten ikke besvarte. | Vurderes |
| SNMP Walk Is Succeeding | Om det siste SNMP-walket lyktes. Usann er tilstanden "SNMP failing": tilgjengelig, men grensesnitt og inventar har sluttet å bli oppdatert. | Vurderes ikke |
| SNMP Response Time (in ms) | Walkets svartid i millisekunder, aldri pingens. | Vurderes ikke |
| SNMP OID Value | Verdien én OID returnerte. | Vurderes ikke |
| SNMP OID Exists | Om en OID returnerer en verdi. | Vurderes ikke |
| SNMP OID Rate (per second) | Hvor fort en teller-OID har vokst per sekund siden forrige polling: en teller bare vokser, så varsle på dette, ikke på verdien. Ingen vurdering før den er lest to ganger. | Vurderes ikke |
| SNMP Interface Is Down | Sann når et administrativt aktivert grensesnitt er nede i drift, eller når enheten ikke lenger lister grensesnittet som kriteriet navngir. | Vurderes ikke |
| SNMP Interface Utilization (in %) | Lenkeutnyttelsen på det travleste grensesnittet. | Vurderes ikke |
| SNMP Interface Errors (per second) | Feilraten på det dårligste grensesnittet. | Vurderes ikke |
| SNMP Fibre Channel Counter (per second) | Én Fibre Channel-teller for en SAN-svitsjs porter — CRC-feil, forkastede rammer, kredittap og resten — per sekund, på den verste porten i omfanget; `*` utløser ett varsel per port. | Vurderes ikke |
| SNMP Transceiver Not Detected | Sann når en port som hadde en modul, ikke har rapportert noen på to pollinger på rad, mens porten er aktivert. | Vurderes ikke |
| SNMP Transceiver Past Alarm Threshold | Sann når en moduls måling er ved eller over en alarmterskel enheten rapporterer, eller enheten melder signaltap eller senderfeil. | Vurderes ikke |
| SNMP Transceiver Past Warning Threshold | Det samme ved advarselstersklene; en modul over en alarmterskel teller også. | Vurderes ikke |
| SNMP Transceiver RX Power Drop (in dB) | Hvor langt under sitt beste døgngjennomsnitt de siste 30 dagene en moduls mottatte effekt ligger. | Vurderes ikke |
| SNMP Transceiver Reading | Én måling — RX- eller TX-effekt (dBm), temperatur (°C), forsyningsspenning (V) eller biasstrøm (mA) — mot en verdi du setter selv, for enheter som ikke rapporterer terskler. Oppfylt når en hvilken som helst lane på en hvilken som helst modul innenfor omfanget passer. | Vurderes ikke |
| SNMP Table Value | Én kolonne i en [SNMP-tabell](#snmp-tabeller), rad for rad. Oppfylt når en hvilken som helst rad innenfor omfanget passer; Row `*` gir ett varsel per rad. | Vurderes ikke |
| SNMP Table Row Is Unhealthy | Sann når en rad innenfor omfanget har en status utenfor kolonnens friske verdier. Row `*` gir ett varsel per rad. | Vurderes ikke |
| SNMP Table Row Count | Hvor mange rader en tabell, eller radene innenfor omfanget, har. | Vurderes ikke |
| SNMP Trap Received (Trap OID) | Oppfylt når en trap med den angitte OID-en kommer inn fra enheten. | Drevet av traps |
| SNMP Trap Varbind Value | Verdiene en trap bærer, eller én varbind i den. | Drevet av traps |

Ved en polling der ikke noe walk kjørte, gir kriteriene merket "Vurderes ikke" ingen avgjørelse i stedet for en negativ. Et kriterium som oppretter en hendelse når SNMP-svartiden er for høy, kan ikke utløses på en enhet som bare pinges, så en enhet med bare ping som overvåkes av walkbaserte kriterier, gir aldri falsk alarm. En polling som ikke kunne lese enhetens grensesnitt eller en tabell, eller som ikke fikk svar over SNMP, gir heller ingen avgjørelse om dem: En hendelse som er åpen for ett av dem, forblir åpen til en polling leser det igjen.

ICMP-sjekkene leser pingen som hver polling allerede sender fra enhetens sonde, ved siden av SNMP-walket, så de trenger ingen Ping-monitor og ingen oppdatering av sonden. De kan vurderes over et tidsrom, slik som svartidssjekkene. En polling fra en sonde som er for gammel til å pinge, gir ingen avgjørelse på dem.

Grensesnittsjekkene krever **Walk Interfaces** slått på i enhetens pollinginnstillinger, slik det er som standard. OID-sjekkene leser enhetens konfigurerte helse-OID-er. Administrativt deaktiverte grensesnitt er nede med vilje og teller aldri som feil.

**SNMP-grensesnittutnyttelse (i %)** tar også **Unormalt høy**, **Unormalt lav** og **Avvikende**, med **Følsomhet** og **Grunnlinjevindu** som på en [Målingsmonitor](/docs/monitor/metrics-monitor). Hvert grensesnitt i omfanget sammenlignes med sin egen utnyttelse i samme time i uken på tidligere dager, slik dette trinnet av monitoren har pollet det, så en reservelinje som går fullt hver natt, vurderes etter sine egne netter, ikke etter de rolige portene ved siden av. Hendelsen eller varselet nevner grensesnittet som ligger lengst utenfor sitt område, og hvor mange flere som ligger utenfor sitt. Et grensesnitt lærer fortsatt, og utløser ingenting, til den timen i uken har to uker av historikken dets.

Utnyttelse som ble pollet før hvert trinn fikk sin egen historikk, hører ikke til noe trinn. En monitor med ett trinn leser den som sin egen, så den trenger ikke lære på nytt; en monitor med flere trinn utelater den, og hvert trinn lærer av sine egne pollinger. Historikken til et grensesnitt går så langt tilbake som monitormålinger lagres: 30 dager, med mindre en selvdriftet installasjon endrer det. Lagres de i under to uker, sammenligner en monitor med ett trinn hvert grensesnitt med området til alle grensesnittene sine samlet, og en monitor med flere trinn fortsetter å lære.

Kriterier for SNMP-tabeller velger en tabell, en kolonne (for SNMP Table Value) og et radomfang. Tomt vurderer hver rad som ett samlet varsel; `*` gir et separat varsel for hver rad, der hvert løses for seg og har navn etter raden sin; alt annet navngir én rad etter navn eller indeks. Tall sammenlignes som tall, og tekst sammenlignes både med råverdien og med etiketten, så Ikke lik `active` og Ikke lik `1` fanger begge en Sophos-tunnel som er nede. En tabell der walket feilet ved denne pollingen, vurderes ikke i stedet for å leses som tom, og tabellkriterier vurderer bare det gjeldende walket, ikke et tidsrom.

Transceiverkriterier har omfang som grensesnittsjekkene: tomt vurderer hver modul som ett samlet varsel, `*` gir et separat varsel for hver port med en modul (hvert løst for seg og med navn etter porten), og alt annet navngir én port etter navn eller alias. De vurderer enhetens [transceivere](#transceivere) slik de er ved denne pollingen, som allerede bærer historikken sin — hvor mange pollinger en modul har manglet, en måneds mottatt effekt — så heller ikke de vurderes over et tidsrom. En polling der lesingen av transceivere feilet, lar dem vurdere den siste gode lesingen, så et åpent varsel løses ikke ved en polling som ikke kunne se.

### En ny monitors kriterier

En ny nettverksenhetsmonitor starter med tre kriterier. De sjekkes i rekkefølge, og det første som treffer, setter monitorens status:

| Kriterium | Treffer når | Status | Utløser |
| --- | --- | --- | --- |
| Offline | Enheten svarer verken på ping eller SNMP: **SNMP-enhet er tilkoblet** er Usann. | Offline | En hendelse |
| SNMP feiler | Enheten svarer på ping, **Enhet er tilgjengelig (ICMP)** er Sann, mens walket feiler, **SNMP-walk lykkes** er Usann. | Online | Et varsel med prosjektets advarselsnivå |
| Online | Enheten svarer på ping eller SNMP. | Online | Ingenting |

At SNMP feiler, betyr ikke at enheten er offline. En endret community string, en stoppet SNMP-agent eller en ACL stopper walket på hver enhet den berører, mens hver av dem fortsatt svarer på ping og videresender trafikk. Ett problem med påloggingsinformasjon på tvers av 3 000 svitsjer er 3 000 varsler som sier at SNMP feiler, med én ting å rette, i stedet for 3 000 enheter som er nede på statussidene dine. Varselet løses ved den første pollingen der walket lykkes.

Kriteriet "SNMP feiler" setter selv statusen til Online, så en enhet som var offline i én polling og kom tilbake med SNMP som fortsatt feilet, står som Online ved den pollingen, med varselet.

Offline krever at begge feiler, ikke bare pingen, fordi utstyr bak en ACL som blokkerer ICMP fra sonden, fortsatt svarer på SNMP og er oppe. Hvis alle enhetene du overvåker, svarer på ping, kan du i stedet la Offline-kriteriet ditt være **Enhet er tilgjengelig (ICMP)** er Usann, og legge til kriterier med **ICMP-svartid (i ms)** eller **ICMP-pakketap (i %)** for en treg lenke eller en lenke med pakketap. For en enhet som bare pinges, meldes det aldri at SNMP feiler: uten walk vurderes ikke det kriteriet.

Monitorer som ble laget før dette, beholder kriteriene de har. For å gi en av dem de nye kriteriene legger du dem til i monitorens kriterieskjema, eller i malen monitorene er laget fra, og bruker **Synkroniser fra mal**.

### Anbefalt varslingspakke

Klikk på **Add Recommended Alerts** i kriterieskjemaet for å legge til et ferdig sett med kriterier: varslene de fleste nettverksoperatører vil ha, uten å bygge dem for hånd hver gang. Pakken fylles ut når du oppretter en monitor fra enhetens side, og det er den malen i den anbefalte varslingspolicyen bærer.

| Kriterium | Utløses når | Oppretter |
| --- | --- | --- |
| Device unreachable | Enheten slutter å svare på ping og SNMP. | Hendelse |
| SNMP walk failing | Enheten svarer på ping, men SNMP-walket feiler. Det holder monitoren online. | Varsel |
| Interface down | Et administrativt aktivert grensesnitt går ned i drift. | Hendelse |
| Interface saturated | Et grensesnitt går over 80 % utnyttelse. | Varsel |
| Interface errors | Et grensesnitt registrerer mer enn 1 feil per sekund. | Varsel |
| Transceiver not detected | En modul oppdages ikke lenger i en port som fortsatt er aktivert, på to pollinger på rad. | Varsel |
| Transceiver past its alarm threshold | En moduls måling er over en alarmterskel enheten rapporterer, eller enheten melder signaltap eller senderfeil. | Varsel |
| Transceiver RX power dropping | En modul mottar minst 2 dB mindre lys enn på sin beste dag de siste 30. | Varsel |

Når enheten walker [SNMP-tabeller](#snmp-tabeller) som oppgir friske verdier, legger pakken også til ett kriterium **SNMP-tabellrad er ikke feilfri** per slik tabell, med Row `*`: en hendelse per rad for tunneler, rutingnaboer og en kontrollers tilgangspunkter ("IPsec Tunnels: row unhealthy", eller "Access Points: row unhealthy" for et tilgangspunkt som har forsvunnet fra kontrolleren sin), og et varsel per rad for maskinvaretabeller og radioer.

SNMP walk failing er med vilje et varsel og ikke en hendelse: enheten er ikke nede, så å vekke noen klokken 2 om natten for det ville vært feil, men inventaret har sluttet å bli oppdatert, og noen bør rette påloggingsinformasjonen. Det utløses aldri på en enhet med bare ping, fordi kriteriet ikke vurderes når det ikke kjørte noe walk, og heller ikke på en enhet som ikke svarer på noe, som er **Device unreachable**: det sjekker også **Enhet er tilgjengelig (ICMP)**.

Det setter også monitorens status til online når det treffer. Varselet løses ved den første pollingen der walket lykkes.

Pakkens andre varsler endrer ingen status, og et kriterium som ikke endrer noen status, avgjør ingen: statusen kommer fra kriteriene som endrer den, Device unreachable, Interface down og tabellenes hendelser, og når ingen av dem treffer, står monitoren på standardstatusen sin, online. En enhet som gikk glipp av en polling og kom tilbake med en port over 80 %, en port som logger feil, en modul over terskelen sin eller en vifte som har sviktet, er derfor online ved den pollingen, med varselet åpent. Tidligere ble den værende offline så lenge noen av disse varslene fortsatte å treffe, med hendelsen løst og statussiden rød: bare det første kriteriet som traff, avgjorde statusen. Monitorer som tidligere ble laget fra pakken, trenger ingen endring for dette. For å holde **SNMP walk failing** stille på en enhet som ikke svarer på noe, legger du til **Enhet er tilgjengelig (ICMP)** er Sann i det kriteriet på en mal eller monitor som tidligere ble laget fra pakken, og bruker deretter **Synkroniser fra mal** på malens monitorer; monitorene til en varslingspolicy følger malen dens av seg selv.

Hvert av pakkens kriterier kontrollerer noe eget, så hvert åpner sitt eget varsel eller sin egen hendelse, uansett hva annet som treffer ved samme polling: en port over 80 % og en port som logger feil ved én polling er **Interface saturated** og **Interface errors**, to varsler som hver løses når sitt eget problem forsvinner. Et kriterium du legger til som kontrollerer det samme som et av pakkens med en annen terskel, for eksempel et kritisk nivå over 95 % for **Interface saturated**, er et nivå av det: enheten eller porten får ett varsel, fra det av de to som kommer først i listen.

De tre transceiverkriteriene gir ett varsel per port (`*`), og er varsler i stedet for hendelser av samme grunn: en mørk modul tar allerede ned grensesnittet sitt, og Interface down kaller ut vakten for det, mens disse sier hvorfor, eller advarer før det skjer. 2 dB er omtrent en tredjedel av lyset borte: godt over de få tidelene av en dB en frisk lenke svinger med fra dag til dag, og tidlig nok til å rense en kontakt før lenken mister marginen sin. Ingen av dem kan utløses på en enhet som ikke rapporterer noen optikk.

Når du har lagt til pakken, velger du alvorlighetsgrader og vaktpolicyer for hvert kriterium som vanlig; tersklene kan redigeres som for ethvert kriterium du bygger selv.

## SNMP-traps

Polling fanger et problem ved neste polling; traps fanger det i løpet av sekunder. Hver sonde kjører en SNMP-trapmottaker som tar imot v1-, v2c- og v3-traps og -informs og videresender dem til OneUptime. Den kvitterer for hver inform den tar imot, slik at enheten slutter å sende den på nytt.

```mermaid title="Fra en trap til en hendelse"
flowchart TB
    Device["Nettverksenhet"]
    Probe["Sondens trapmottaker<br/>UDP 162"]
    Match["OneUptime matcher<br/>kilde-IP-en mot en enhet"]
    Monitors["Enhetens nettverks-<br/>enhetsmonitorer"]
    Incident["Hendelse eller varsel"]
    Device -->|"Trap"| Probe
    Probe -->|"Videresendt"| Match
    Match --> Monitors
    Monitors -->|"Kriterium oppfylt"| Incident
```

### Slå på trapmottakeren

Mottakeren er slått på som standard og lytter på UDP 162. Konfigurer den på sonden med miljøvariabler:

| Miljøvariabel | Beskrivelse | Standard |
| --- | --- | --- |
| `PROBE_SNMP_TRAP_RECEIVER_ENABLED` | Sett til `false` for å slå av trapmottakeren. | `true` |
| `PROBE_SNMP_TRAP_RECEIVER_PORT` | UDP-porten mottakeren lytter på. | `162` |
| `PROBE_SNMP_TRAP_RATE_LIMIT_PER_MINUTE` | Hvor mange traps den videresender per minutt før den forkaster resten. | `300` |
| `PROBE_SNMP_ENGINE_ID` | Sondens SNMPv3-motor-ID i hex (5 til 32 oktetter). Sett den bare for å beholde motor-ID-en til en mottaker som denne sonden erstatter. | Avledet fra sondens ID |

Grensen gjelder for alle enheter til sammen. Når den er brukt opp, kommer traps fra en enhet som har sendt mindre enn en tiendedel av den, fortsatt gjennom, opptil like mange til for alle slike enheter, slik at én støyende enhet ikke bringer de andre til taushet. Sonden forkaster resten og logger hvor mange, og hvilken adresse som sendte flest. Den kvitterer ikke for en inform den forkaster, så enheten sender den på nytt.

Med vertsnettverk, som alle oppsettene på siden [Egendefinerte sonder](/docs/probe/custom-probe) bruker, tar sonden imot traps på vertens egen adresse. Uten det publiserer du UDP-porten, slik at traps kan nå den:

```bash
docker run ... -p 162:162/udp oneuptime/probe
```

Utenfor Docker krever en port under 1024 utvidede rettigheter: kjør sonden med dem, eller sett `PROBE_SNMP_TRAP_RECEIVER_PORT` til en port over 1024 og send enhetenes traps dit. En mislykket binding logges og påvirker aldri pollingen. Siden til sonden nevner en port den ikke kan åpne, og sonden prøver igjen hvert 30. sekund.

`probe-1`, sonden en selvhostet OneUptime kjører med Docker Compose, bruker serverens eget nettverk og tar imot traps på port 162 der. Hvis et annet program på serveren holder den porten, setter du `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_PORT=1162` i `config.env`, kjører `npm start` og sender enhetenes traps til port 1162. `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_ENABLED=false` slår av trapmottakeren dens.

Pek deretter enhetenes trapdestinasjon mot sonden; på Cisco IOS for eksempel:

```text
snmp-server host <probe-ip> traps version 2c <community>
```

### SNMPv3-traps og -informs

En SNMPv3-trap er signert, og som regel kryptert, med en brukers nøkler, så en sonde tar bare imot en fra en bruker den kjenner: SNMPv3-påloggingsinformasjonen til enhetene som er tildelt den, og standard-påloggingsprofilen til hver lokasjon som den er **Standardsonde** for. Hver enhets egen SNMP-påloggingsinformasjon, påloggingsprofilen dens og standarden for lokasjonen dens teller alle, så en enhet som polles over v2c, kan likevel sende trapene sine som lokasjonens SNMPv3-bruker, og en enhet som ikke er lagt til ennå, kan sende trapene sine som lokasjonens. Ingenting settes opp på sonden:

1. Gi enheten, påloggingsprofilen dens eller lokasjonen dens SNMPv3-brukeren som enheten sender trapene sine som: brukernavn, sikkerhetsnivå og autentiserings- og personvernprotokoller med passordfrasene sine (se [SNMP-påloggingsinformasjon og påloggingsprofiler](#snmp-påloggingsinformasjon-og-påloggingsprofiler)).
2. Pek enhetens SNMPv3-traps mot sonden. På Cisco IOS for eksempel:

   ```text
   snmp-server group TRAPS v3 priv
   snmp-server user san-monitor TRAPS v3 auth sha <auth-passphrase> priv aes 128 <priv-passphrase>
   snmp-server host <probe-ip> traps version 3 priv san-monitor
   ```

OneUptime gir hver sonde SNMPv3-brukerne dens hvert tretti sekund, så endret påloggingsinformasjon, en endret profil eller en enhet som flyttes til en annen sonde, gjelder innen ett minutt, mens mottakeren fortsetter å lytte. Påloggingsinformasjonen forblir kryptert i ro, som ved polling, og sonden holder den bare i minnet og logger den aldri.

Hver bruker kommer med adressene til enhetene som har den, og sonden prøver først brukerne til enhetene som har kildeadressen til en trap, deretter de andre, høyst 64 brukere med samme navn per trap. En enhet som er lagt til med DNS-navnet sitt, tar med seg adressen navnet slås opp til, slått opp på nytt hvert femte minutt, så brukeren dens prøves først uansett hvor mange enheter som deler brukernavnet, slik det er med en bruker for hele flåten med en egen passordfrase per lokasjon.

**Hvilke nøkler som når hvilken sonde.** En sonde får nøyaktig disse SNMPv3-brukerne, og ingen andre:

| Påloggingsinformasjon | Gis til |
| --- | --- |
| En enhets egen SNMPv3-påloggingsinformasjon | Sonden enheten er tildelt. |
| Påloggingsprofilen en enhet angir | Sonden enheten er tildelt. |
| En lokasjons standard-påloggingsprofil | Sonden til hver enhet på lokasjonen, og lokasjonens egen **Standardsonde**, allerede før en enhet på lokasjonen er lagt til. |

Et prosjekts øvrige påloggingsprofiler, standarden til en annen lokasjon og standarden til en lokasjon som bare arver sonden sin fra en overordnet lokasjon, når ingen sonde. Brukerne til ett prosjekt når aldri sonden til et annet prosjekt. En global sonde får brukerne til hvert prosjekt som bruker den, hver med prosjektene som har den, og en trap som er signert med en av dem, lagres bare i et prosjekt der prosjektets egen påloggingsinformasjon signerte den: enhetene til ett prosjekt får aldri trapene til et annet prosjekt, uansett hvilken adresse de sender fra.

Mottakeren tar imot protokollene som polling bruker: MD5-, SHA-1-, SHA-256- og SHA-512-autentisering og DES-, AES-128- og AES-256-personvern. En trap må komme med minst den sikkerheten brukeren dens er satt opp for: trapene til en authPriv-bruker avvises hvis de kommer uautentiserte eller ukrypterte.

**Traps, informs og sondens motor-ID.** En trap autentiseres med enhetens egen SNMP-motor-ID, så det er ingenting å sette opp. En inform autentiseres med sondens motor-ID, som de fleste enheter finner selv. Noen trenger å få den skrevet inn: På Cisco IOS skriver du `snmp-server engineID remote <probe-ip> <engine-id>` før du oppretter brukeren. Åpne **Monitorer → Innstillinger → Sonder** og velg sonden: Kortet **SNMP-traps** viser motor-ID-en, klar til å kopieres. En global sondes står i kolonnen **SNMPv3-motor-ID** i listen **Globale sonder** samme sted, og på siden **Logger** for hver enhet på den. Den er avledet fra sondens ID og forblir derfor den samme gjennom omstarter, oppgraderinger og mellom replikaer av sonden; sett `PROBE_SNMP_ENGINE_ID` for å velge en annen.

Informs kvitteres, både for v2c og v3. En inform som sendes på nytt fordi kvitteringen gikk tapt, kvitteres på nytt og registreres én gang.

**Tidsvinduet.** Som `snmptrapd` fra Net-SNMP avviser mottakeren en trap der motorens boots og tid går mer enn 150 sekunder tilbake i forhold til enhetens siste trap: en avspilt eller forsinket kopi, eller en enhet som startet på nytt uten å telle omstarten i motor-bootsene sine. En inform må ligge innenfor 150 sekunder av sondens egen tid.

**Avviste SNMPv3-traps** sendes aldri videre, og ingenting de inneholdt, blir lagret eller logget: bare hvor de kom fra, hvilken bruker de ble sendt som og hvorfor. Sondens kort **SNMP-traps** viser dem fra det siste døgnet, for eksempel «12 SNMPv3-traps fra 10.20.0.5 mislyktes: ukjent bruker «san-monitor»», hver med enhetene den kom fra, lenket til sidene deres, og hva som må endres. Kortet nevner bare enhetene du kan lese, så den som kan lese sonden, men ikke enhetene dens, ser hver avvisning under adressen sin. Sidene **Oversikt** og **Logger** for en enhet sier det samme om trapene som kom fra enheten: fra vertsnavnet, fra en av enhetens **Andre adresser** eller fra adressen DNS-navnet slås opp til, som OneUptime slår opp når det matcher traps med enheter. Der viser en inform som er sendt til en annen motor-ID, sondens motor-ID sammen med den, klar til å kopieres. En trap som tas imot fra den adressen som den brukeren, fjerner det.

En sonde som kjører flere replikaer, har en trap-mottaker i hver, og hver ser bare trapene som når frem til den. Kortet viser dem alle samlet: avvisningene fra hver replika, talt på tvers av dem, når en av dem sist tok imot en trap, og hvorfor en ikke kan lytte, hvis en ikke kan. En replika som slutter å rapportere, for eksempel en pod som er byttet ut, faller ut innen to minutter.

En global sonde betjener mange prosjekter, så den har ikke noe slikt kort. Det den avviser, deles opp etter prosjekt når det kommer inn, og hvert prosjekt ser bare avvisningene fra adressene til sine egne enheter, skrevet inn eller slått opp fra DNS-navnene deres, på sidene til disse enhetene. En avvisning fra en adresse som ingen enhet på sonden har, eller som enheter fra mer enn ett prosjekt har, uansett hvordan hver av dem har den, vises ikke for noe prosjekt: et DNS-navn som slås opp til en adresse som en enhet i et annet prosjekt har, viser avvisningen for ingen av dem. En trap som er sendt som et brukernavn prosjektet ditt ikke har, vises som en ukjent bruker, uansett hva annet sonden fant, siden det er det prosjektet ditt ville endret.

| Årsak | Hva som må endres |
| --- | --- |
| Ukjent bruker | Ingen enhet på sonden har en SNMPv3-bruker med det navnet. Legg den til i enhetens påloggingsinformasjon, påloggingsprofilen dens eller standarden for lokasjonen dens, eller rett navnet på enheten. |
| Feil passordfrase eller protokoll for autentisering | Gjør enhetens passordfrase og protokoll for autentisering lik dem OneUptime har for brukeren. |
| Feil passordfrase eller protokoll for personvern | Gjør enhetens passordfrase og protokoll for personvern lik dem OneUptime har for brukeren. |
| Utenfor tidsvinduet | Enhetens motorklokke gikk bakover. Trapene dens tas imot igjen så snart den teller en omstart i motor-bootsene sine. |
| Sendt til en annen motor-ID | En inform ble sendt til en annen motor-ID enn sondens. Gi enheten sondens motor-ID. |
| Mindre sikkerhet enn brukeren er satt opp for | Still inn sikkerhetsnivået for enhetens traps til det OneUptime har for brukeren. |

I trap-historikken sier en SNMPv3-trap hva som kom, ved siden av OID-en og varbindene: versjon 3, brukeren den ble autentisert som, om den også var kryptert, og motor-ID-en til enheten som sendte den.

### Slik knyttes traps til monitorer

Traps matches gjennom enhetsinventaret:

1. En trap kommer inn til en sondes mottaker, som venter opptil ett sekund på flere og videresender dem samlet til OneUptime, i den rekkefølgen den mottok dem.
2. OneUptime ser etter nettverksenhetene som er tildelt den sonden, der vertsnavnet, eller en av **Andre adresser**, er trapens kilde-IP-adresse, eller der DNS-navnet slås opp til den.
3. Trapen logges i enhetens traphistorikk, og hver nettverksenhetsmonitor på en enhet som passer, vurderer den mot kriteriene sine, som regel et filter **SNMP-trap mottatt (trap-OID)**. På en selvhostet server med telemetriinntak slått av (`DISABLE_TELEMETRY_INGESTION=true`) logges ikke traps, men monitorene vurderer dem fortsatt og oppretter hendelser og varsler. Loggen av en trap går gjennom prosjektets [drop-filtre og scrub-regler](/docs/telemetry/drop-filters-and-scrub-rules) og [loggpipelines](/docs/telemetry/log-pipelines) som alle andre logger; monitorene vurderer selve trapen, også når loggen dens blir droppet.

Matchingen skjer på adresse, ikke på påloggingsinformasjon, så en enhet med bare ping kan likevel ta imot v1- og v2c-traps: en enhet du ikke har lesepålogging for, kan likevel sende dem. En SNMPv3-trap trenger i tillegg brukeren den er signert med (se [SNMPv3-traps og -informs](#snmpv3-traps-og-informs)), og matches deretter også på adressen sin, og på hvem som signerte den når enheter deler adressen. Registrer enheten med adressen den sender traps fra, eller legg til den adressen under **Andre adresser** på enhetens side **Innstillinger**. Generiske SNMPv1-traps (coldStart, linkDown, linkUp og så videre) gjøres om til standard SNMPv2-varslings-OID-er, så linkDown treffer trap-OID `1.3.6.1.6.3.1.1.5.3` uansett SNMP-versjon.

En enhet som er lagt til med DNS-navnet sitt, matches på adressen der sonden sist pollet den, og på adressen navnet slås opp til, som OneUptime slår opp med serverens egen resolver når ingen enhet har trapens adresse som vertsnavn eller blant sine **Andre adresser**. Det slår opp navnene til en sonde to om gangen, så resten av serveren aldri venter på dem. Hvert svar beholdes i fem minutter og slås deretter opp på nytt i bakgrunnen mens det fortsatt gjelder, og så lenge DNS ikke svarer, gjelder det siste svaret videre i opptil et døgn. Et navn som ikke får svar, spørres på nytt etter tretti sekunder. En trap som kan være fra en enhet der navnet ikke har fått svar ennå, venter på svaret i opptil ti minutter, og trapene etter den fra samme adresse venter bak den, så de evalueres i rekkefølge. Syslog-meldinger og flytposter som sonden videresender, matches på samme måte, men venter høyst fem sekunder; navn som ikke har fått svar innen da, fortsetter å bli slått opp for dem som kommer etter.

**Enheter som sender fra én adresse.** Noen enheter sender trapene sine fra en adresse de deler: blade-servere fra administrasjonsadressen til chassiset sitt, klyngemedlemmer fra en virtuell adresse, enheter bak en NAT. En v1- eller v2c-trap bærer ikke annet enn den adressen, og går til hver enhet som har den, så en monitor for hver av dem kan opprette en hendelse. En SNMPv3-trap er signert, og går til enheten den kom fra. Av enhetene som har adressen dens, går den bare til dem i et prosjekt der påloggingsinformasjonen signerte den, deretter til den der pollingen leser motor-ID-en den ble sendt fra, deretter til den som har påloggingsinformasjonen som signerte den. **Oversikt** for en enhet viser enhetens egen **SNMPv3-motor-ID** så snart en polling leser den, uansett hvilken SNMP-versjon enheten polles med: en SNMPv3-polling får den fra enhetens agent, og en v1- eller v2c-polling ber agenten om dens `snmpEngineID` over enhetens community eller, når communityens SNMP-visning utelater den, ved oppdagelse av SNMPv3-motoren på enhetens adresse, som ikke krever påloggingsinformasjon. Bare enhetens egen polling setter den, aldri en trap. Gi derfor hver enhet sin egen SNMPv3-bruker, eller la pollingen lese motor-ID-en: enheter som deler standardbrukeren til en lokasjon, skilles fra hverandre så snart alle unntatt én er pollet. En trap som ingenting skiller ut, går til hver enhet som har adressen, slik en v2c-trap gjør.

**En enhet som ikke er lagt til ennå.** En trap fra en adresse som ikke tilhører noen enhet, lagres som fra en ukjent kilde, og nettverkets side **Hendelser** viser adressen under **Sender syslog eller SNMP-traps, ennå ikke en enhet**, enten trapen er en hendelse eller en leverandørs egen trap som bare finnes i Logger. **Legg til som enhet** der, eller på hendelsen dens, åpner skjemaet med adressen og sonden fylt ut. På et prosjekts egen sonde lagres hver slik trap. På en global sonde lagres bare en SNMPv3-trap som er signert med ett prosjekts påloggingsinformasjon, i det prosjektet, så lenge det har en enhet på sonden eller en lokasjon som den er standardsonde for: en v1-, v2c- eller uautentisert trap kan komme fra hvem som helst, og lagres ingen steder. En trap som er signert med en lokasjons standard-påloggingsprofil, fyller også ut den lokasjonen, så den nye enheten polles av lokasjonens standardsonde med den profilen, slik naboene blir.

#### Eksempel: opprett en hendelse ved linkDown

- **Filtertype**: SNMP-trap mottatt (trap-OID)
- **Filtervilkår**: Lik
- **Verdi**: `1.3.6.1.6.3.1.1.5.3`

Filteret tilbyr også Inneholder, Starter med og Slutter med, så ett kriterium kan treffe en familie av enterprise-traps etter OID-prefiks.

#### Eksempel: skill mellom hendelser som deler én trap-OID

Noen produsenter sender hver hendelse som den samme trapen og legger hendelsen i en tekst-varbind: hver melding fra en Sophos Firewall er `sfosNotification` (`1.3.6.1.4.1.2604.5.1.8.1.1`) med meldingen i `sfosTrapMessage` (`1.3.6.1.4.1.2604.5.1.8.1.2`). Kombiner de to i ett kriterium:

- **SNMP-trap mottatt (trap-OID)**: Lik `1.3.6.1.4.1.2604.5.1.8.1.1`
- **Varbind-verdi i SNMP-trap**: varbind-OID `1.3.6.1.4.1.2604.5.1.8.1.2`, Inneholder `IPSec`

Et negativt filter (Inneholder ikke, Ikke lik, Er tom) er bare oppfylt når ingen varbind innenfor omfanget passer den positive formen. La varbind-OID-en stå tom for å søke i hver varbind trapen bærer.

## Malvariabler for varsler

Hendelses- og varselmaler på en nettverksenhetsmonitor kan bruke disse variablene:

| Variabel | Beskrivelse |
| --- | --- |
| `{{isOnline}}` | Om enheten kan nås via ping eller SNMP (true eller false) |
| `{{responseTimeInMs}}` | SNMP-walkets tid i millisekunder |
| `{{failureCause}}` | Feilmeldingen når SNMP-walket feilet |
| `{{isTimeout}}` | Om SNMP-walket fikk tidsavbrudd (true eller false) |
| `{{oidResponses}}` | OID-svarene, som en array |
| `{{OID_NAME}}` | Verdien til én OID, etter navnet: `{{sysUpTime}}` |
| `{{sysName}}` | Enhetens navn fra SNMP-systemgruppen |
| `{{sysDescr}}` | Enhetens beskrivelse fra SNMP-systemgruppen |
| `{{sysObjectId}}` | Produsentens enterprise-OID (enhetens fingeravtrykk) |
| `{{sysLocation}}` | Enhetens plassering fra SNMP-systemgruppen |
| `{{downInterfaces}}` | Grensesnittene som er administrativt oppe, men nede i drift, hvert med `name`, `alias` og `interfaceIndex` |
| `{{interfacesTotal}}` | Hvor mange grensesnitt som ble walket |
| `{{interfacesUp}}` | Grensesnitt som er oppe både administrativt og i drift |
| `{{interfacesDown}}` | Grensesnitt som er administrativt oppe, men nede i drift |
| `{{interfaceWalkFailure}}` | Feilmeldingen når grensesnittwalket feilet |
| `{{trapOid}}` | Trapens OID, ved sjekker en trap utløste |
| `{{trapSourceIp}}` | Adressen trapen kom fra, ved sjekker en trap utløste |
| `{{trapVarbinds}}` | Varbindene trapen bar, hver med `oid` og `value` |
| `{{trapInterface}}` | Grensesnittet en trap handler om: navnet den har med seg, eller det enhetens gjennomgang registrerte for indeksen |
| `{{trapAlarmCounter}}` / `{{trapAlarmDirection}}` | Ved en RMON-alarm (en MDS-port-monitor-alarm) telleren som krysset terskelen sin, og `rising` eller `falling` |
| `{{trapAlarmValue}}` / `{{trapAlarmThreshold}}` | Ved en RMON-alarm tellerens verdi og terskelen den krysset |
| `{{tables.<key>.rowCount}}` | Radene som ble walket i en [SNMP-tabell](#snmp-tabeller), etter nøkkelen: `{{tables.ipsec_tunnels.rowCount}}` |
| `{{tables.<key>.unhealthyRowCount}}` / `{{tables.<key>.unhealthyRows}}` | Radene med en status utenfor de friske verdiene sine, hver med `name`, `index` og `values.<column>` |
| `{{tables.<key>.rows}}` | Hver rad (opptil 50), hver med `name`, `index` og `values.<column>`, med kolonnenavn med små bokstaver og mellomrom som `_` |
| `{{snmpTable}}` / `{{snmpTableRow}}` | Ved et varsel per rad (Row `*`), tabellen og raden det gjelder |

`{{isOnline}}` fylles ut ved hver polling. Alle andre variabler kommer fra SNMP-walket, så ved en polling med bare ping er de alle tomme: skriv maler som starter med `{{isOnline}}` og enhetens navn hvis en policys omfang kan inkludere enheter uten påloggingsinformasjon. Grensesnitt- og systemvariablene krever også at grensesnittwalk er slått på, og trapvariablene settes bare når en trap utløste sjekken. En hendelsestittel som denne:

```text
{{downInterfaces.0.name}} on {{sysName}} is down
```

blir til "Gi0/1 on core-switch-01 is down". [Maler for hendelser og varsler](/docs/monitor/incident-alert-templating) forklarer maler generelt.

## Nettverkstopologi

**Nettverk → Topologi → Enhetstopologi** er et levende kart over nettverket ditt, bygget fra LLDP-naboene som grensesnittwalks samler inn, med CDP lagt til i Cisco-miljøer. Administrerte enheter er fylt ut og ikke-administrerte LLDP-peers er hule; en nodes farge er enhetens status, og et klikk på en administrert enhet åpner den.

For at kartet skal fylles ut:

- Gi enhetene SNMP-påloggingsinformasjon. Nabotabeller kommer fra walket, så en enhet med bare ping vises på kartet, men rapporterer ingen egne naboer.
- Hold **Walk Interfaces** slått på i enhetenes pollinginnstillinger: nabotabellene walkes sammen med grensesnittene.
- Slå på LLDP, eller CDP på Cisco-enheter, på selve enhetene.
- På et Meraki-nettverk kobler du til dashbordet. En [Meraki-tilkobling](/docs/monitor/network-traffic#cisco-meraki-uten-netflow) tegner kablene Meraki kjenner, også dem til en MX som bare svarer på ping.

Klikk på en ikke-administrert peer, så registrerer **Legg til i overvåking** den som en sondepollet enhet. Den tar sonden naboene er enige om, så den pinges fra første polling, og du kan legge til påloggingsinformasjon senere hvis den viser seg å ha SNMP.

### Former og ikoner for enhetsroller

Hver enhetsrolle har en form og kan ha et ikon tegnet inni, begge satt under **Nettverk → Innstillinger → Enhetsroller**. Formen sier hvor en enhet sitter i nettverket, og ikonet sier hva den er, så roller med samme form, som en skriver, en kiosk og en kasse, kan skilles med et blikk.

Velg et ikon blant de 29 OneUptime tegner: **På kartet** viser rollen slik kartet vil tegne den, og **Fjern ikon** gir rollen bare formen sin. En ny rolle starter på ikonet navnet foreslår, så "Lobby Kiosk" starter på kiosken. De innebygde rollene har ikoner, og roller laget før ikonene fikk ikonet navnet deres foreslår, når det foreslår et.

Kartet tegner ikonet så snart du zoomer nok inn til å lese navn, i stedet for antallet grensesnitt, som blir i verktøytipset og i panelet. Ikonet er også i forklaringen, i PDF-eksporten, i enhetslisten og på hver enhets sider. Ikonene tegnes av OneUptime og lastes ikke opp, så de får enhetens statusfarge, forblir skarpe ved enhver zoom og skrives ut slik de vises.

Gjennom API-et tar en rolles `topologyIcon` en av disse nøklene: `router`, `switch`, `firewall`, `wireless-access-point`, `load-balancer`, `modem`, `cellular`, `internet`, `cloud`, `server`, `virtual-machine`, `storage`, `desktop`, `laptop`, `mobile-phone`, `tablet`, `ip-phone`, `printer`, `camera`, `display`, `speaker`, `barcode-scanner`, `pos-terminal`, `kiosk`, `ups`, `power`, `sensor`, `iot-device` og `door-access`. Store og små bokstaver spiller ingen rolle, en tom verdi fjerner ikonet, og alle andre verdier avvises.

### Oppdagede enheter

**Nettverk → Topologi → Oppdagede enheter** viser hver enhet svitsjene, ruterne og nettverkskontrollerne dine har sett, overvåket eller ikke. Listen åpner på **Ikke overvåket**, enhetene det ennå gjenstår å ta stilling til; **Overvåket**, **Skjult på kartet** og **Alle** viser resten. Kartets knapp **Oppdagede enheter** åpner den og sier hvor mange enheter som ikke overvåkes; på kartet til en lokasjon åpner den listen til den lokasjonen. En enhets **Navn** er klassifiseringen du ga den med **Rediger klassifisering**, ellers vertsnavnet, IP-adressen eller MAC-adressen, aldri produsenten. Ved siden av står **IP-adresse**, **MAC-adresse**, **Leverandør**, **Sett på** (svitsjen, porten og VLAN-et), **Sist sett** og **Tilstand**: **Overvåket**, med en lenke til enheten, **Bare oppdaget**, **Skjult på kartet** eller **Ikke sett nylig**. Søket finner en enhet på navn, IP-adresse, leverandør eller MAC-adresse, med eller uten skilletegn. **Sist sett** sier når en enhet sist var der.

Velg enheter, eller hver enhet som samsvarer med søket, og deretter:

- **Legg til i overvåking** importerer dem slik vertene fra en skanning importeres (se [Import av det en skanning fant](#import-av-det-en-skanning-fant)), med de samme valgene: hvor ofte de sjekkes, og om hver får en monitor fra en monitormal. En **Enhetsrolle** sier hva de er, og en **SNMP-påloggingsprofil** går gjennom dem; uten profil pinges en enhet og gås gjennom med standardprofilen til lokasjonen når lokasjonen har en. Hver enhet havner på lokasjonen der den ble sett, beholder MAC-adressen den ble sett med, og polles av sonden til svitsjen som så den. En enhet som allerede er lagt til, men ennå ikke har en monitor, får en fra malen du velger, og ingenting annet ved den endres: Vinduet nevner de nye enhetene og dem som får en monitor, hver for seg, og åpner på **Én monitor for hver enhet** når alle de valgte enhetene allerede er lagt til. En enhet som allerede har en monitor, holdes utenfor, og det samme gjør en enhet som ennå ikke har en IP-adresse, til ARP-tabellen til en ruter eller en nettverkskontroller rapporterer en: Vinduet nevner begge, med grunnen. Ingenting legges til to ganger: En enhet der MAC-adressen allerede tilhører en enhet i prosjektet, eller der IP-adressen allerede tilhører en enhet på lokasjonen, viser **Allerede lagt til**. Importen kjører på serveren, så du kan lukke vinduet: Listen viser importen til den er ferdig.
- **Skjul på kartet** tar dem av topologikartet for alle i prosjektet når du har bekreftet. Ingenting slettes, og en overvåket enhet skjules aldri: Kartet tegner den som enheten den er, og overvåkingen dens endres ikke. **Vis på kartet** setter dem tilbake, og **Vis dem** ved kartets antall skjulte noder viser alle skjulte noder i prosjektet igjen på én gang.

Knappene på en rad gjør det samme for én enhet. På kartet står IP-adressen til en node under navnet, og søket finner også en node på IP-adressen eller MAC-adressen, uansett hvordan en svitsj skrev den. Klikk på en oppdaget enhet på kartet, så tilbyr panelet **Legg til i overvåking**, som legger den til på samme måte, og **Skjul på kartet**.

En enhet som ikke er sett på 30 dager, fjernes fra listen og kartet, med mindre den overvåkes, er klassifisert eller er lagt til eller endret av noen. Linjen under listen sier hvor lenge enheter blir værende; Prosjekteiere og Prosjektadministratorer endrer det under **Flere innstillinger → Usette enheter → Fjern etter**: 7, 14, 30, 60, 90, 180 eller 365 dager, eller **Aldri**. Listen kontrolleres hver time, og ingenting en svitsj eller kontroller har sett, fjernes mens den ikke rapporterer noe. En fjernet enhet som sees igjen, kommer tilbake som ny og vises på kartet, også om den var skjult før. Fjernede enheter blir værende i databasen i 30 dager og slettes deretter for godt, på alle installasjoner, også selvhostede.

### Velg oppsettet kartet åpner med

**Map options → Arrange the map** legger ut kartet som **Automatisk**, **By network layer**, **Concentric**, **Hub and spoke** eller **Parent and child**. Kartet åpner med oppsettet som er merket **Standard**: **Automatisk** for alle enheter og **By network layer** for en lokasjon, med mindre prosjektet ditt har valgt et oppsett for alle. Alle kan bytte oppsett mens de ser på kartet; neste gang åpner det med standarden igjen.

Prosjekteiere og Prosjektadministratorer velger standarden: bytt til et oppsett og velg **Make default for everyone**. Deretter åpner hver visning av enhetskartet med det: **Enhetstopologi**, en lokasjon på **Kart** og fanen **Nettverk** under **Topologi**. På standardoppsettet sender **Clear default** hvert kart tilbake til sin egen standard. Flyttede posisjoner lagres for hvert oppsett i nettleseren din, så kartet åpner med plasseringen du laget i det oppsettet.

### Finn frem i et stort nettverk

I oppsettet **Parent and child** tegner en enhet med seks eller flere enheter som ikke har noe under seg, dem som et kompakt rutenett under seg i stedet for én lang rad, koblet med rettvinklede linjer som ikke krysser noen enhet eller noe navn. Oppsettet velger rutenettformen som får hele kartet til å passe på skjermen i størst mulig størrelse.

En enhet med noe under seg har en knapp `−` under navnet: velg den for å skjule grenen til enheten og antallet enheter den inneholder, for eksempel `+24`, og velg antallet for å vise den igjen. **Skjul alle grener** og **Vis alle grener**, ved siden av zoomknappene, folder kartet sammen til en oversikt og ut igjen. Nettleseren din husker skjulte grener for hver lokasjon.

For å se én gren for seg selv klikker du på enheten og velger **Vis bare denne grenen**. Kartet viser da enheten og alt under den, med stien fra toppen av nettverket øverst: velg et trinn for å utvide visningen til grenen til den enheten, eller **Vis hele kartet** for å se alt igjen.

Søket flytter kartet til enhetene det finner. Pilene ved siden av antall treff, eller Enter i søkefeltet, går til hvert treff etter tur og markerer det med en ring. I oppsettet **Parent and child** forblir stien fra toppen av nettverket ned til hvert treff uthevet, og et treff i en skjult gren telles også, med en knapp som åpner grenene det ligger i.

Når du har dratt enheter, bytter en bryter øverst på kartet mellom **Tilpasset oppsett · 2 flyttet** og **Opprinnelig oppsett**: det opprinnelige oppsettet er kartet slik OneUptime ordner det, og det tilpassede oppsettet ditt beholdes til du bytter tilbake. **Reset layout** forkaster det.

### Eksporter kartet som PDF

**Eksporter PDF**, øverst på kartet, laster ned kartet du ser på som en PDF du kan legge ved en vurdering, en endringsforespørsel eller en hendelsesgjennomgang, eller lese offline. Hver visning av enhetskartet har den: **Enhetstopologi**, en lokasjon på **Kart** og fanen **Nettverk** under **Topologi**.

PDF-en inneholder:

- Hele kartet, ikke bare delen på skjermen, tegnet som vektorer så det forblir skarpt ved enhver zoom. Hver enhet har navnet sitt, formen for typen med rollens ikon inni og fargen for statusen (Up, Down eller Unknown). Hver lenke tegnes i sin tilstand, og enheter uten lenker grupperes under **Not linked to anything**.
- Din visning av det: oppsettet du valgte, enhetene du dro, og filtrene dine — skjulte nodetyper, endepunktenes VLAN, et helsefilter eller et søk, som toner ned enhetene som ikke passer. Toppteksten sier hvilke filtre som var på.
- Tegnforklaringen, og en topptekst med prosjektet, lokasjonen og tidspunktet for eksporten.
- To tabeller: hver enhet (type, sort, status, produsent og modell, adresse, grensesnitt og antall lenker), og hver forbindelse (porten i hver ende, tilstanden, utnyttelsen og hvordan den ble funnet).

En liten lokasjon får plass på én A4-side. Et større nettverk får en større første side, slik at enhetsnavnene forblir lesbare når du zoomer inn, og tabellene følger på A4-sider. PDF-en er alltid lys, uansett hvilket tema du bruker, og lages i nettleseren din fra kartet på skjermen. Teksten er på engelsk: navn i skriftsystemer den innebygde skriften ikke kan tegne, som kinesisk, japansk eller kyrillisk, erstattes, og PDF-en sier fra.

### Ping og traceroute fra kartet

Et klikk på en administrert enhet på kartet åpner skuffen dens, og skuffens seksjon **Tilkobling** svarer på de to spørsmålene som pleier å følge "er den oppe?": hvordan har den hatt det, og kan jeg nå den akkurat nå.

- **Round-trip time, past hour** er et lite diagram over enhetens pingsvartid fra dens egne pollinger, med den nåværende, gjennomsnittlige og høyeste verdien under og timens verste pakketap ved siden av. **Åpne målinger** åpner enhetens side **Målinger**. En enhet som ikke er pinget den siste timen, viser **No ping data in the last hour.**
- **Ping** sender fem ICMP-ekkoforespørsler til enheten og rapporterer om den svarte, laveste, gjennomsnittlige og høyeste svartid, jitter og pakketap. En enhet som svarer på noen av dem, rapporteres som tilgjengelig, med pakketap.
- **Traceroute** rapporterer veien fra sonden til enheten hopp for hopp — hoppnummeret, verten som svarte, og svartiden — med hopp uten svar merket `* * *` og, når ruten ikke nådde enheten, hoppet der den brøt sammen.

Begge kjører fra enhetens tildelte sonde, ikke fra OneUptime-serveren, så svaret er utsikten fra der enheten faktisk overvåkes. Sonden henter forespørselen innen omtrent ti sekunder, og resultatet vises så snart den rapporterer tilbake. Hvis sonden ikke har svart innen to minutter, sier skuffen det og foreslår å kontrollere at sonden er online og kjører en versjon som støtter diagnostikk. En enhet uten sonde viser en merknad som peker på siden **Innstillinger** i stedet for knappene. Å kjøre en diagnostikk krever tillatelsen **Create Network Device Diagnostic**, som Prosjektmedlemmer har; uten den er knappene skjult, men svartidsdiagrammet vises fortsatt.

Resultatene beholdes i to dager og slettes deretter. De samme verktøyene finnes på enhetens oversikt, på kortet **Tilkobling** rett under statusen og de åpne hendelsene og varslene, for når du kommer til enheten i stedet for til kartet. **Ping** og **Traceroute** står i kortets overskrift, og ved siden av svartidsdiagrammet viser **Siste sjekk** enhetens siste ping eller traceroute den siste timen, din eller en kollegas: hvor lenge siden den kjørte, hvem som kjørte den og hva den fant. En sjekk som fortsatt venter på sonden sin, plukkes opp når siden åpnes, og resultatet vises så snart sonden rapporterer tilbake. Uten tillatelsen er knappene skjult, men den siste sjekken vises fortsatt.

### Enheter med bare ping og svitsjporten deres

En kasse, et håndsett, en kiosk eller et kamera snakker verken LLDP eller CDP, så ingenting de rapporterer, kan plassere dem på kartet. Svitsjen deres vet det likevel: hver walket svitsj rapporterer videresendingstabellen sin, hvilken MAC den lærte på hvilken port, og kartet bruker det til å tegne enhetens kabel, fra svitsjen til enhetens egen node, med porten og VLAN-et den ble lært på. Lenken utledes fra det siste walket hver gang kartet lastes, så når enheten flytter til en annen port eller svitsj, følger kartet etter ved neste polling.

For det må kartet vite hvilken lært MAC som er enhetens. Det finnes to måter, og du trenger sjelden noen av dem for hånd:

- Fra en ARP-tabell: når en ruter på lokasjonen, eller en hvilken som helst walket enhet der walket returnerer en ARP-tabell, har **Collect Connected Endpoints** slått på, binder tabellen hver adresse til en MAC, og en registrert enhet der vertsnavnet er den adressen, får **MAC-adresse** fylt ut. En MAC som er lært slik, rettes når et senere walk binder adressen til en annen MAC; en MAC du har skrevet inn, røres aldri. Enheter som er registrert etter IP-adresse, slik discovery importerer dem, trenger ingenting mer.
- Ved å skrive den inn: angi **MAC-adresse** på enheten, på siden **Innstillinger** eller kortet på oversikten, når vertsnavnet er et DNS-navn eller ingen ruter på lokasjonen walkes. Alle de vanlige skrivemåtene godtas.

Svitsjen enheten henger på, trenger også **Collect Connected Endpoints** slått på: det er derfra porten kommer. Adresser matches innenfor enhetens lokasjon, siden hver filial har en `10.0.0.5`; en MAC treffer uansett lokasjon.

En [Meraki-tilkobling](/docs/monitor/network-traffic#cisco-meraki-uten-netflow) gjør alt dette uten at noe må slås på. Klientlisten til Meraki viser hvilken svitsj og port hver klient er på, så en enhet plasseres så snart den svitsjen er en nettverksenhet her, på samme lokasjon. Listen gir også enheten MAC-adressen, og det Meraki kaller en klient, er navnet på enheten under **Oppdagede enheter** og på kartet, med mindre du gir den en egen klassifisering. Den leses hver andre time, så en ny enhet kan bruke så lang tid på å dukke opp. Så lenge Meraki rapporterer en klient, går porten dens foran en gjennomgått videresendingstabell, fordi Meraki kan skille en tilgangsport fra en opplink. En Wi-Fi-klient plasseres bare på tilgangspunktet sitt når den er en enhet her: Telefonene på et gjestenettverk holdes utenfor kartet.

Enhetens oversikt har et kort **Koblet til** som navngir svitsjen, porten og VLAN-et. En svitsj, ruter eller brannmur som rapporterer naboene sine over LLDP eller CDP, viser dem der i stedet: sin egen port, naboen (en lenke når den er en enhet her) og porten i den andre enden, med **Åpne kartet** ved siden av. På kartet viser enhetens skuff det samme under **Koblet til**, og lenkens skuff sier at den ble lært fra svitsjens videresendingstabell. Parent-Child-visningen tegner enheten under svitsjen. En lenke du har tegnet for hånd under **Enhetslenker** for det samme paret, slås sammen med den lærte i stedet for å doble den: den lærte porten erstatter en feilskrevet, og en forelder du har satt på den håndtegnede lenken, beholdes.

![Parent-Child-topologivisning som tegner en kasse med bare ping under svitsjen sin via en lært lenke](/docs/static/images/NetworkTopologyLearnedLink.png)

![Lenkens skuff forklarer at svitsjen lærte enhetens MAC-adresse på port Gi0/4](/docs/static/images/NetworkTopologyLearnedLinkDrawer.png)

![Kortet Connected to på en enhets oversiktsside navngir svitsjen, porten og VLAN-et](/docs/static/images/NetworkDeviceConnectedToCard.png)

## Beste praksis

- **Registrer alt, legg til påloggingsinformasjon der du kan.** En enhet uten SNMP-påloggingsinformasjon har likevel en status, en lokasjon og en plass på kartet, så ikke utelat noe mens du leter etter en community string.
- **Sett standardverdier for overvåking på lokasjonene dine.** En standardsonde og en standard påloggingsprofil per lokasjon betyr at en ny enhet kan legges til med bare adressen, og at et bytte av påloggingsinformasjon for en hel lokasjon er én redigering.
- **Foretrekk påloggingsprofiler fremfor påloggingsinformasjon per enhet, og SNMPv3 fremfor v2c.** Å bytte en community string berører da én profil i stedet for hundrevis av enheter, og v3 legger til autentisering og kryptering.
- **Oppdag, og importer deretter.** En discovery-skanning er raskere og mindre feilutsatt enn å legge til enheter for hånd, og alt den finner, polles fra det øyeblikket det importeres.
- **Skriv ned en flåtes varsling som en policy.** En policy dekker enhetene du er i ferd med å oppdage, i tillegg til dem du har; monitorer som bygges for hånd, dekker bare dem du hadde.
- **Registrer enheter med adressen de sender traps fra**, eller oppgi den adressen under **Andre adresser**: traps matches på kilde-IP.
- **Hold grensesnittwalk slått på for svitsjer og rutere, og slå på Collect Connected Endpoints på hver lokasjons svitsjer og ruter.** Grensesnittwalket driver grensesnittvarsler, utnyttelse og kartet; endepunktwalkene plasserer hver enhet med bare ping på porten den er koblet til.
- **Reserver overstyringen med bundet monitor for utstyr ingen sonde kan nå.** Den slår av pollingen, og med den grensesnitt, inventar og enhetens egne målinger.

## Feilsøking

:::details En enhet blir stående som Venter
En enhet viser **Venter** så lenge ingenting har rapportert om den ennå. Les tillegget ved siden av statusen:

- **Spørringer slått av**: slå **Polling Enabled** på igjen. Ingenting poller enheten før du gjør det.
- **Ingen sonde**: tildel en sonde. Ingenting poller enheten før du gjør det.
- **Ingen monitor**: enheten har [overstyringen med bundet monitor](#overstyringen-med-bundet-monitor) uten noe bundet. Bind en monitor, eller bruk **Switch to Probe Polling** slik at sonden pinger den.
- Ingen tillegg i det hele tatt: enheten har en sonde og venter på første polling. I en stor flåte deler en sonde ut et begrenset antall enheter per syklus, så den første pollingen kan ta lengre tid enn enhetens intervall.

En enhet som bare pinges, blir også stående som Venter når sonden ikke kan sende ping og enheten heller ikke svarer på TCP-port `80`. Siden til sonden sier under **Selvsjekker** om den kan, og hvorfor ikke.

Hvis en enhet med bare ping blir stående som Venter i timevis mens enheter med påloggingsinformasjon på den samme sonden går fint, sjekk den sondens versjon. En sonde fra før polling med ping først kan ikke pinge en enhet, og å gi den en enhet uten påloggingsinformasjon ville fått den til å walke med en standard-community og rapportere en frisk enhet som Down. Derfor holder serveren tilbake enheter med bare ping fra en gammel sonde og logger én advarsel per batch som navngir sonden og hvor mange enheter den holdt tilbake. De enhetene blir stående som Venter, synlig ventende og aldri feilaktig Down, til sonden oppgraderes; da rapporterer de ved neste syklus uten at noe annet må gjøres.
:::

:::details En enhet er Up, men merket med "SNMP failing"
Enheten svarer på ping, og SNMP-walket gjør det ikke. I rekkefølge etter sannsynlighet:

- Påloggingsinformasjonen er feil eller er byttet. Sjekk [kjeden av påloggingsinformasjon](#snmp-påloggingsinformasjon-og-påloggingsprofiler): enhetens egen påloggingsinformasjon vinner over profilen, som vinner over lokasjonens.
- SNMP er ikke aktivert på enheten, eller agenten har stoppet.
- En ACL eller brannmur blokkerer UDP 161 fra sonden.
- For v3 stemmer ikke brukernavnet, autentiseringsprotokollen eller -nøkkelen, personvernprotokollen eller -nøkkelen, eller sikkerhetsnivået med enheten.

Enheten beholder i mellomtiden de siste grensesnittene og det siste inventaret: de er frosset, ikke tømt, og det er akkurat det merkingen forteller deg.
:::

:::details Kolonnen Interfaces viser "No SNMP"
Enheten ble pollet, og det ble ikke forsøkt noe walk, fordi det ikke ble funnet brukbar påloggingsinformasjon noe sted i kjeden. Legg til påloggingsinformasjon på enheten, pek den mot en påloggingsprofil, eller sett en standardprofil på lokasjonen. Det er en normal tilstand for en telefon, et kamera eller en PDU: ikke hver enhet trenger å walkes.
:::

:::details Grensesnitt vises ikke på en enhet med påloggingsinformasjon
- Sjekk at **Walk Interfaces** er slått på i enhetens pollinginnstillinger.
- Sjekk malvariabelen `{{interfaceWalkFailure}}` og monitorens logger: enheten begrenser kanskje IF-MIB-undertreet for påloggingsinformasjonen din.
:::

:::details En enhet med bare ping er ikke koblet til svitsjen sin
Kartet tegner kabelen for en enhet med bare ping fra svitsjens videresendingstabell, og for det må tre ting stemme:

- Svitsjen samler inn endepunkter: **Collect Connected Endpoints** slått på i pollinginnstillingene, med påloggingsinformasjon som lar walket lykkes. Enhetens oversikt viser et kort **Koblet til** så snart en svitsj har lært den.
- Enhetens MAC er kjent: **MAC-adresse** er angitt, eller en ruter på lokasjonen samler inn endepunkter og enhetens vertsnavn er adressen som ruterens ARP-tabell binder. En enhet som er registrert etter DNS-navn uten MAC, kan ikke matches, så skriv inn MAC-en.
- Samme lokasjon: en adresse matches bare mot en enhet på den samme lokasjonen som svitsjen som lærte den. En enhet uten lokasjon matches bare på adresse når den svitsjen heller ikke har noen lokasjon; hvis svitsjen er på en lokasjon, legg enheten på den samme. En MAC treffer uansett lokasjon.

Panelet til enheten på kartet viser hva av dette som mangler. På et Meraki-nettverk erstatter klientlisten til Meraki de to første: Sjekk at svitsjen er en nettverksenhet her, på samme lokasjon, og regn med to timer før en ny enhet dukker opp.

Hvis enheten står bak en ikke-administrert svitsj eller en hub, lærer den administrerte svitsjen hver MAC bak den på én port, og det er den porten kartet tegner: den fysiske sannheten slik den administrerte svitsjen ser den.
:::

:::details Bare noen av de oppdagede enhetene ble importert
En import fra **Se gjennom resultater** svarer på dette i sitt siste trinn: hver vert den ikke importerte, og hver enhet den importerte uten monitoren sin, står under årsaken, og et nytt forsøk prøver bare de mislykkede vertene igjen. For å se den senere klikker du på **Se gjennom resultater** på skanningen og så på **Vis resultater**.

For en automatisk importregel svarer kjøringsrapporten på det, i dialogen som åpnes når en kjøring er ferdig, ikke i en logg. En kjøring som stoppet ved batchgrensen, sier det og navngir det som gjenstår: trykk på **Kjør regel** igjen, så fortsetter den der den stoppet. En kjøring som ble ferdig, men gjorde krav på færre verter enn du forventet, sier hvor resten ble av: stoppet av en unntaksregel, allerede registrert på den adressen, eller ikke truffet av regelens kriterier.

Når enhetene er der, men ikke monitorene: enheter og monitorer er separat arbeid, så en regel som fikk monitormalen sin etter at enhetene ble importert, rapporterer ingen importerte enheter og bare opprettede monitorer. Det er regelen som gjør nøyaktig det arbeidet som gjensto, ikke en mislykket import; se [Importer automatisk med automatiske importregler](#importer-automatisk-med-automatiske-importregler).
:::

:::details En SNMP-tabell viser ingen rader
- Enheten returnerte ingenting under de kolonne-OID-ene. Walk en av dem fra sondens nettverk (`snmpwalk -v2c -c <community> <device> <column OID>`): en kolonne som enheten ikke implementerer, har ingen rader.
- SNMP-visningen påloggingsinformasjonen din bruker, inkluderer kanskje ikke det undertreet; en begrenset v3-bruker ser ofte bare systemgruppen og IF-MIB.
- Sophos' tunnelstatus krever SFOS v20 eller nyere; Cambiums klientantall viser 0 før fastvare 6.5.3.
- En Wi-Fi-tabell forblir tom til SNMP slås på der produsenten setter det (se [Støttede Wi-Fi-produsenter](#støttede-wi-fi-produsenter)); Juniper Mist-tilgangspunkter og Aruba Centrals AOS 10-tilgangspunkter svarer ikke på SNMP i det hele tatt.
- En tabell som står under **Waiting for the first walk**, er ikke walket ennå; den vises etter enhetens neste vellykkede SNMP-polling.
:::

:::details Kortet Transceivere vises ikke
- Enheten rapporterer ingen optikk, eller ingen den eksponerer via SNMP. Walk ENTITY-SENSOR-MIB fra sondens nettverk (`snmpwalk -v2c -c <community> <device> 1.3.6.1.2.1.99.1.1.1.1`): ingen rader betyr at agenten ikke rapporterer sensorer på den måten.
- **Walk Interfaces** er slått av i enhetens pollinginnstillinger: transceivere leses med grensesnittwalket og matches til portene det finner.
- SNMP-visningen påloggingsinformasjonen din bruker, inkluderer kanskje ikke ENTITY-MIB eller produsentens transceivertabell; en begrenset v3-bruker ser ofte bare systemgruppen og IF-MIB.
- En Cambium cnMatrix-svitsj rapporterer transceiverne sine fra fastvare 4.5.
:::

:::details Traps kommer ikke frem
- Publiser og tillat UDP 162 hele veien til sonden, eller porten i `PROBE_SNMP_TRAP_RECEIVER_PORT`.
- Sjekk at enhetens vertsnavn, eller en av **Andre adresser**, er adressen den sender traps fra: det er slik traps matches mot enheter.
- Sjekk sondens side og logger for bindingsfeil: porten er i bruk, eller det mangler rettigheter til en port under 1024.
:::

:::details SNMPv3-traps avvises
- Åpne **Monitorer → Innstillinger → Sonder** og velg sonden: Kortet **SNMP-traps** viser hver avviste kilde med årsak og hva som må endres.
- SNMPv3-brukeren må høre til en enhet som er tildelt den sonden: enhetens egen påloggingsinformasjon, påloggingsprofilen dens eller standarden for lokasjonen dens. En bruker på en enhet som er tildelt en annen sonde, teller ikke.
- En inform trenger i tillegg sondens motor-ID, som vises på samme kort. En enhet som har fått en feil, står oppført som avsender til en annen motor-ID.
- På en global sonde finnes det ikke noe slikt kort: sidene **Oversikt** og **Logger** for hver enhet viser avvisningene som kom fra den, også for en enhet som er lagt til med DNS-navnet sitt.
- Etter en endring tar sonden i bruk de nye brukerne innen ett minutt.
:::

:::details Test SNMP fra sondens nettverk
Før du legger til påloggingsinformasjon på en enhet, test den med kommandolinjeverktøyene fra sondens eget nettverk:

:::tabs
@tab SNMP v2c
```bash
snmpget -v2c -c public 192.168.1.1 1.3.6.1.2.1.1.1.0
```
@tab SNMPv3
```bash
snmpget -v3 -u username -l authPriv -a SHA -A authpassword -x AES -X privpassword 192.168.1.1 1.3.6.1.2.1.1.1.0
```
:::

Et svar med enhetens beskrivelse betyr at sonden kan walke den med den påloggingsinformasjonen.

Når enheten er lagt til, kjører siden **SNMP-walk** den testen for deg fra sonden, med påloggingsinformasjonen OneUptime har lagret for den, og viser alt enheten svarer på: se [Finn OID-er med en SNMP-walk](#finn-oid-er-med-en-snmp-walk).
:::

## Neste steg

:::cards
- [Nettverkslokasjoner](/docs/monitor/network-sites): Grupper enheter i steder og oppsummer helsen deres oppover i treet.
- [Nettverkstrafikk](/docs/monitor/network-traffic): Se hvem som snakker med hvem, ut fra enhetenes flytposter.
- [Nettverkshendelser](/docs/monitor/network-events): Se hva enhetene dine rapporterer i sysloggen, og bli varslet om det.
- [Guider per nettverksleverandør](/docs/monitor/network-vendor-guides): Sophos, Extreme og Cambium, fra start til slutt.
- [Pakkeopptak](/docs/probe/packet-capture): Ta opp pakker på en enhets sonde for Wireshark.
:::
