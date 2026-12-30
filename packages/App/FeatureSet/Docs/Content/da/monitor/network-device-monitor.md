# Netværksenheds-monitor

Overvåg switches, routere, firewalls, access points, PDU'er, kameraer og printere: alt med en adresse på dit netværk, uanset om det taler SNMP eller ej.

Tilføj en enhed med dens adresse og en sonde, og sonden pinger den efter en tidsplan: enheden får en status som oppe eller nede, en plads på netværkskortet og en stemme i sin lokations tilstand. Giv den SNMP-loginoplysninger, og den samme sonde laver også et SNMP-walk af den: interfaces og optikken i dem, hardwareinventar, LLDP- og CDP-naboer og tilstands-OID'er. Tilføj en monitor, eller en advarselspolitik for en hel flåde, og dens pollinger og traps opretter hændelser og advarsler.

:::cards
- [Tilføj en enhed](#tilføj-en-netværksenhed): Dens adresse og en sonde, på én side.
- [Find et netværk](#find-enheder-med-en-netværksscanning): Scan et adresseområde, og importér det, der svarer.
- [Læs enheder via SNMP](#snmp-loginoplysninger-og-loginprofiler): Interfaces, optik, inventar og tilstand.
- [Få advarsler](#advarsler): En monitor til én enhed, en politik til en flåde.
- [Se kortet](#netværkstopologi): Naboer tegnet live, eksporteret som PDF.
- [Løs et problem](#fejlfinding): Afventende enheder, walks der fejler, traps der ikke kommer.
:::

## Sådan virker det

```mermaid title="Sådan holdes øje med en netværksenhed"
flowchart TB
    Probe["Sonde på<br/>enhedens netværk"]
    Device["Netværksenhed"]
    Data["Status, metrikker,<br/>interfaces, kort"]
    Monitor["Netværksenheds-<br/>monitor"]
    Policy["Advarselspolitik"]
    Incident["Hændelse eller advarsel"]
    Probe -->|"Ping, hver<br/>polling"| Device
    Probe -->|"SNMP-walk, med<br/>loginoplysninger"| Device
    Device -->|"SNMP-traps"| Probe
    Device --> Data
    Data --> Monitor
    Policy --->|"Opretter og vedligeholder"| Monitor
    Monitor -->|"Kriterie opfyldt"| Incident
```

Enheden og monitoren udfører forskellige opgaver:

| Del | Hvad den gør | Hvornår du har brug for den |
| --- | --- | --- |
| Enheden | Dens sonde poller den efter enhedens egen tidsplan. Hver polling registrerer tilgængelighed, ping-svartid og pakketab; en polling med SNMP-loginoplysninger læser også enhedens identitet, interfaces, naboer og tilstands-OID'er. | Altid: enheden er det, du tilføjer. |
| En monitor | Vurderer kriterier mod hvert pollingresultat og hver trap fra enheden og opretter hændelser og advarsler. | Kun til hændelser og advarsler. Status, inventar, grafer og kortet kræver ingen monitor. |

## Før du begynder

- **En sonde, der kan nå enheden.** Sonden pinger og walker enheden fra sit eget netværk, så en enhed på en privat adresse kræver en [brugerdefineret sonde](/docs/probe/custom-probe) inde i det netværk: en sonde på det offentlige internet kan ikke nå den.
- **SNMP, til mere end ping.** Valgfrit. En v1- eller v2c-community string, eller en SNMPv3-bruger, sat op på enheden, med UDP 161 åben fra sonden. Uden det bliver enheden kun pinget.
- **Traps, syslog og flows.** Valgfrit. Sonden modtager SNMP-traps på UDP 162, syslog på UDP og TCP 5140, og flowposter på UDP 2055, 4739 og 6343, så åbn dem fra dine enheder til sonden.

## Netværksoversigten

**Netværk → Oversigt** er der, hvor Netværk-området åbner, og den starter med svaret: én sætning, der siger, om dit netværk har det godt, og når det ikke har, hvad der er galt, de værste nyheder først.

| Hvad der står | Hvornår |
| --- | --- |
| **3 enheder er nede** | En enheds sonde eller monitor kan ikke nå den. |
| **2 lokationer kræver opmærksomhed** | Alle enheder svarer, men en lokations tilstand er ikke driftsklar. |
| **5 interfaces er nede** | Alle enheder svarer, men porte er mørke. |
| **2 enheder rapporterer ikke deres detaljer** | De svarer på ping, men deres SNMP-walk fejler, så deres interfaces og tilstand bliver ikke opdateret: som regel loginoplysningerne. |
| **Venter på første tjek** | Der er tilføjet enheder, og deres sonde har ikke tjekket dem endnu. |
| **Alle 40 enheder er oppe** | Alle enheder svarer. Enheder, der stadig venter på deres første tjek, tælles på en linje for sig. |

Under den siger én linje, om noget opretter en hændelse, når en enhed går ned: hvor mange [advarselspolitikker](#advarselspolitikker) der er slået til, eller et link **Opsæt advarsler**, når der ingen er. Knapperne **Tilføj enhed** og **Discover Devices** ved siden af åbner de formularer, og felterne og listerne nedenunder giver detaljerne: enheder og lokationer, der kræver opmærksomhed, flåden pr. producent og de seneste scanninger.

Før noget er tilføjet, fører oversigten dig i stedet gennem tre trin. **Sæt en sonde på dit netværk**: en sonde pinger og gennemgår dine enheder inde fra deres netværk, så **Tilføj en sonde** navngiver en, viser kommandoen, der starter den, og følger med, når den opretter forbindelse. **Tilføj dine enheder**: **Find enheder** scanner et adresseområde, så du kan vælge, hvad du vil tilføje, bedst til et helt netværk eller en ny lokation, og **Tilføj én enhed** tilføjer én ud fra dens IP-adresse eller værtsnavn. **Få besked, når en enhed går ned**: **Opsæt advarsler** åbner [advarselspolitikkerne](#advarselspolitikker), hvor den anbefalede politik er ét klik væk. På OneUptime Cloud kræver det Growth-abonnementet at [tilføje en sonde](/docs/probe/custom-probe): under det siger trinnet det og linker i stedet til dine faktureringsindstillinger, og OneUptimes egne sonder på internettet kan stadig tjekke enheder med en offentlig adresse.

Netværk-menuen holder det, du åbner hver dag, synligt: **Oversigt**, **Enheder**, **Lokationer**, **Kort**, **Trafik**, **Begivenheder** og **Opdagelse**. Resten er foldet sammen i sektioner, og en sektion folder sig selv ud på hver af sine sider:

| Sektion | Sider |
| --- | --- |
| **Topologi** | **Enhedstopologi**, **Opdagede enheder**, **Latensmatrix**, **Lokationslinks**, **Enhedslinks** |
| **Regler** | **Regler for automatisk import**, **Regler for lokationstildeling**, **Navngivningsregler**, **Ejerregler**, **Etiketregler**, **Linkregler**, **Auditlogs** |
| **Indstillinger** | **Advarselspolitikker**, **SNMP-loginoplysninger**, **Enhedsroller**, **Lokationstyper**, **Adressenavne**, **Skabeloner til OID-indsamling** |
| **Avanceret** | **SNMP-walk**, **Arkiverede enheder** |

## Tilføj en netværksenhed

:::steps
### Åbn listen over enheder
Gå til **Netværk → Enheder**, og klik på **Tilføj enhed**. **Tilføj enhed** på Netværk-**Oversigt** åbner den samme formular.

### Skriv enhedens adresse
Skriv dens IP-adresse eller værtsnavn i **Værtsnavn**. Lad **Navn** være tomt for at opkalde enheden efter dens værtsnavn.

### Kontrollér lokationen og sonden
Vælg den **Lokation**, enheden står i, hvis du bruger lokationer. **Sonde** udfylder sig selv med lokationens standardsonde, eller med projektets eneste brugerdefinerede sonde; sørg for, at det er en sonde, der kan nå enheden.

### Tilføj enheden
Klik på **Tilføj enhed**. Inden for et par minutter pinger sonden enheden, og dens status skifter til **Oppe** eller **Nede**. Med SNMP-loginoplysninger udfyldes enhedens oversigt også med dens identitet, interfaces og tilstand efter det første vellykkede walk.
:::

Formularen er én side — værtsnavnet, et navn, lokationen og sonden — med **SNMP** og **Flere felter** foldet sammen nedenunder. Den spørger ikke om, hvordan enheden overvåges: hver enhed, du tilføjer, polles af sin sonde, og [tilsidesættelsen med bundet monitor](#tilsidesættelsen-med-bundet-monitor) ligger på enhedens side **Indstillinger** til de få enheder, der har brug for den.

En enheds oplysninger — navn, beskrivelse, rolle, lokation, etiketter og adresser — redigeres bagefter ét sted: kortet **Device Settings** på dens side **Indstillinger**. Kortet **Enhedsoplysninger** på dens oversigt viser dem med et link **Rediger i Indstillinger**.

### Enheden

| Felt | Beskrivelse | Påkrævet |
| --- | --- | --- |
| Værtsnavn | Den IP-adresse eller det værtsnavn, sonden pinger og walker via SNMP, når enheden har loginoplysninger. | Ja |
| Navn | Et genkendeligt navn, såsom core-switch-01. Lad det være tomt, og enheden bliver opkaldt efter sit værtsnavn. API'et gør det samme: en enhed, der oprettes uden navn, bliver opkaldt efter sit værtsnavn. | Nej |
| Site | Den [netværkslokation](/docs/monitor/network-sites), enheden står i. Lokationens tilstand opsummeres fra dens enheder og monitorer, og en lokation med en standardsonde udfylder sonden nedenfor. | Nej |
| Sonde | Den sonde, der pinger enheden, walker den via SNMP, når den har loginoplysninger, og modtager dens traps, syslog og [flowposter](/docs/monitor/network-traffic). Den skal kunne nå enheden direkte: en sonde på det offentlige internet kan ikke nå en privat adresse. | Ja |

**Sonde** udfylder sig selv, hvor den kan: et projekt med præcis én brugerdefineret sonde starter med den, og valg af en lokation erstatter den med [lokationens standardsonde](/docs/monitor/network-sites#overvågningsstandarder). Den overskriver aldrig en sonde, du selv har valgt. Sæt en standardsonde på dine lokationer, så kan en enhed tilføjes alene med sin adresse. Et projekt uden egen sonde får det at vide under feltet: **Tilføj en sonde** ved siden af åbner oversigtens dialog i en ny fane, så formularen bliver, som du forlod den, og projektets egne sonder står først på listen under **Dine sonder**.

### Flere felter (foldet sammen)

| Felt | Beskrivelse | Påkrævet |
| --- | --- | --- |
| Beskrivelse | Fritekst. | Nej |
| Device Role | Core-switch, access-switch, firewall og så videre. Bestemmer enhedens niveau på kortet, formen og ikonet kortet tegner den med, og afgrænser advarselspolitikker. | Nej |
| MAC-adresse | Enhedens egen MAC. Kortet bruger den til at placere en enhed, der hverken taler LLDP eller CDP, på den switchport, der lærte den; se [Enheder kun med ping og deres switchport](#enheder-kun-med-ping-og-deres-switchport). Læres som regel for dig fra en routers ARP-tabel. | Nej |
| Opret også en Ping-monitor til hændelser | Sonden pinger allerede enheden og giver den en status; en Ping-monitor er det, der gør mislykkede ping til en hændelse. Sæt kryds, og der oprettes en på værtsnavnet, bundet til enheden, når du gemmer. Den tæller med i dit abonnement, og dens hændelser er slået fra, indtil du slår dem til fra monitorens side. | Nej |

Når du sætter kryds ved Ping-monitoren, vises **Ping from probes**, monitorens egne sonder. De skal kunne nå enhedens netværk; lad feltet være tomt for at bruge projektets standardsonder. Brug hellere [advarselspolitikker](#advarselspolitikker) til at advare om mange enheder på én gang.

### SNMP (foldet sammen, valgfrit)

Lad den være foldet sammen, og enheden bliver kun pinget: den sammenfoldede sektion siger det i én sætning. Enheden får stadig en status fra sin første polling og står stadig i sin lokation og på kortet, men har ingen interfaces, inventar eller tilstands-OID'er, før den har loginoplysninger. Fold sektionen ud for at skrive en community string eller en v3-bruger, eller for at vælge en gemt loginprofil.

:::tabs
@tab SNMP v1 / v2c
| Felt | Beskrivelse | Påkrævet |
| --- | --- | --- |
| SNMP-version | V1, V2c eller V3. | Ja, starter på V2c |
| SNMP Community String | v1- eller v2c-community string'en, såsom `public`. | Nej: tom betyder kun ping |
| SNMP Port | Den UDP-port, agenten lytter på. Står den på 161, gælder porten fra den legitimationsprofil, enheden bruger. | Nej, 161 som standard |
| SNMP Credential Profile | Et gemt sæt loginoplysninger, der bruges i stedet for at skrive loginoplysninger her. | Nej |
@tab SNMPv3
| Felt | Beskrivelse | Påkrævet |
| --- | --- | --- |
| SNMP v3 Security Level | No Auth, No Priv; Auth, No Priv; eller Auth, Priv. | Ja |
| SNMP v3 Username | Sikkerhedsnavnet (brugeren), der er sat op på enheden. | Ja: tom betyder kun ping |
| SNMP v3 Authentication Protocol | MD5, SHA, SHA-256 eller SHA-512. | Med godkendelse |
| SNMP v3 Authentication Key | Adgangsfrasen til godkendelse. | Med godkendelse |
| SNMP v3 Privacy Protocol | DES, AES eller AES-256. | Med privatliv |
| SNMP v3 Privacy Key | Adgangsfrasen til privatliv (kryptering). | Med privatliv |
| SNMP v3 Context | Kun for en agent, der svarer for flere enheder på én adresse, hver i sin egen kontekst: en logisk Brocade-switchs `VF:128`. | Nej |
:::

Loginoplysninger, der er skrevet på enheden, vinder over en loginprofil, der er valgt ved siden af dem, og enhedens lokation kan også have en standardprofil. Loginoplysninger i en profil er krypteret i hvile. Loginoplysninger, der er skrevet på en enhed, er også krypteret i hvile og beskyttet af de samme læserettigheder.

## Ændr mange enheder på én gang

En discovery-scanning af en kundes netværk henter snesevis af enheder, der hører til én lokation, deler én rolle og kommer fra én producent. Du åbner dem ikke én ad gangen: markér dem på listen **Enheder**, ved at sætte kryds ved rækker eller markere alle enheder, filtrene matcher, og åbn **Massehandlinger**.

| Handling | Hvad den gør |
| --- | --- |
| **Angiv lokation** / **Ryd lokation** | Flytter hver markeret enhed til den lokation, du vælger, hvor den tæller med i lokationens tilstand; en enhed uden egen sonde overtager lokationens standardsonde. **Ryd lokation** tager dem ud af deres lokationer. En enhed, som en lokationstildelingsregel matcher, vender tilbage til reglens lokation ved sin næste polling, så til enheder, som discovery bliver ved med at finde, skal du hellere tilføje en regel under **Netværk → Regler → Regler for lokationstildeling**; dialogen **Angiv lokation** linker til den. |
| **Angiv enhedsrolle** / **Ryd enhedsrolle** | Giver hver markeret enhed én rolle, som de tyve switches, der alle er "Access Switch". Rollerne er projektets egne, under **Netværk → Indstillinger → Enhedsroller**, som dialogen linker til. **Ryd enhedsrolle** udleder hver enheds rolle fra dens SNMP-identitet igen. |
| **Opret monitorer** | Giver hver markeret enhed en monitor fra den skabelon, du vælger, som en import gør: monitoren fra en netværksenhedsskabelon læser enhedens forespørgsler, og monitoren fra en Ping-, IP-, Port- eller NTP-skabelon tjekker enhedens egen adresse. En enhed, der allerede har en monitor fra den skabelon eller en af samme type, der tjekker det samme, beholder den og får ikke endnu en. |
| **Anvend producentskabelon** | Tilføjer en [producentskabelon](#producenternes-tilstandsskabeloner)s tilstands-OID'er og SNMP-tabeller til hver markeret enhed. **Match hver enheds producent**, dialogens første valg, vælger hver enheds egen skabelon ud fra det, dens SNMP-walk rapporterer, så en blandet markering får den rigtige overalt; eller vælg én skabelon til dem alle. |

Hver handling er én dialog og én gemning for hele markeringen, og hver enhed går gennem de samme kontroller som en redigering på dens egen side Indstillinger: rettigheder, din rolles etiket- og ejeromfang og grænserne for, hvad en enhed må indsamle.

**Anvend producentskabelon** viser, hvad den vil gøre, før den gør noget: hvor mange enheder der får hvilken skabelon, og hvor mange den lader være og hvorfor. Den tilføjer til det, hver enhed allerede indsamler, og fjerner intet, og en enhed, der allerede har alt i skabelonen, skrives ikke igen. Den lader være: en enhed med bundet monitor (intet poller den), en enhed, der er knyttet til en [OID Collection Template](#skabeloner-til-oid-indsamling) (skabelonen bestemmer, hvad den indsamler, så tilføj producentens OID'er dér) og, ved matchning, en enhed, der endnu ikke er walket via SNMP, eller hvis producent ikke har nogen skabelon.

**Opret monitorer** kører på serveren, op til 5.000 enheder ad gangen, og den stopper ikke, når du lukker dialogen. Dialogen tæller monitorerne, efterhånden som hver enkelt oprettes, allerede findes eller fejler, og **Stands** stopper kørslen efter den enhed, der er ved at få sin monitor. **Prøv igen** prøver kun de enheder, der fejlede, igen, og at køre den igen på de samme enheder opretter intet to gange. En enhed, der får sin status fra en monitor, der er bundet til den, får ingen netværksenheds-monitor, fordi intet poller den. Hver monitor tæller med i dit abonnement: et abonnement uden plads tilbage nægter at starte, og når det bliver fyldt op undervejs, vises de resterende enheder blandt dem, der ikke fik tildelt nogen monitor, med årsagen, så de kan prøves igen, når der er plads.

Når en handling er færdig, viser den, hvor mange enheder der blev ændret, hvilke der fejlede og hvorfor — en enhed, din rolle ikke må redigere, en liste over sin grænse — og hvilke den ikke ændrede og hvorfor: en enhed, der allerede var i den lokation eller rolle, eller en, som producentskabelonen lader være.

De øvrige massehandlinger beskrives der, hvor de hører til: **Set OID Collection Template** under [OID Collection Templates](#skabeloner-til-oid-indsamling), **SNMP-walk** under [Walk af mange enheder på én gang](#walk-af-mange-enheder-på-én-gang), **Set SNMP Credential Profile**, **Switch to Probe Polling** og **Create Ping Monitors** under [Samlet](#samlet), og **Shorten Names to Hostname** under [Sådan navngives fundne enheder](#sådan-navngives-fundne-enheder).

## Hvad en polling faktisk gør

Hver polling af en sonde-pollet enhed er et ping. Når enheden har brugbare SNMP-loginoplysninger, kører sonden også et fuldt SNMP-walk. De to kører side om side, og walket venter aldrig på pinget, så SNMP-udstyr bag en ACL, der smider ICMP væk, stadig rapporterer **Oppe**.

Sonden pinger de IPv4-enheder, hvis pollinger starter samtidig, fra én `fping`-proces med de to ekkoer med et sekunds mellemrum, som `ping` ville sende hver af dem. En enhed, der ikke svarer på nogen af dem, pinges igen med operativsystemets `ping`, som rapporterer hvorfor. Enheder angivet med et værtsnavn eller en IPv6-adresse og alle enheder på en sonde uden `fping` pinges med `ping`, hvilket koster sonden mere CPU.

En sonde, der ikke kan sende ping, opretter i stedet forbindelse til enhedens TCP-port `80`. En enhed, der accepterer eller afviser forbindelsen, er **Oppe**, og en, der har svaret der før og nu er tavs, er **Nede**. Tavsheden fra en enhed, der aldrig har svaret der, siger intet, for ingen har pinget den: med SNMP-legitimationsoplysninger afgør walket det alene, og uden dem beholder enheden den status, den havde, dens monitorer vurderes ikke, og efter 15 minutter får deres ejere besked. Rundturstid og pakketab måles ikke uden ping. Se [Hvad en sonde skal bruge for at pinge](/docs/probe/custom-probe#hvad-en-sonde-skal-bruge-for-at-pinge).

| Resultat | Enhed kun med ping | Enhed med SNMP-loginoplysninger |
| --- | --- | --- |
| Status (Up eller Down) | Fra pinget | Fra pinget eller walket: det er nok, at én af dem svarer |
| Ping-svartid og pakketab | Registreret som enhedsmetrikker | Registreret som enhedsmetrikker |
| SNMP-svartid | — | Walkets tid, aldrig pingets |
| Interfaces, naboer, endepunkter | — | Fra et vellykket walk |
| Systemidentitet, producent, model, serienummer | — | Fra et vellykket walk |
| Tilstands-OID'er og SNMP-tabeller | — | Fra et vellykket walk |

Brugbare loginoplysninger er et v1- eller v2c-sæt med en community string, eller et v3-sæt med et brugernavn, fundet gennem [kæden af loginoplysninger](#snmp-loginoplysninger-og-loginprofiler). Et tomt sæt springes over, så en enhed bliver aldrig walket med et gættet standard-community.

Pakketab genbruger [Ping-monitorens](/docs/monitor/ping-monitor) serie, så det læses ens i hele produktet. Svartiden har sin egen serie, `oneuptime.monitor.ping.round.trip.time`, fordi den almindelige svartid på en netværksenhed er SNMP-walkets. Enhedens side **Metrikker** viser interfaceudnyttelse og tilstands-OID'er i grafer; svartiden for den seneste time tegnes i enhedens skuffe på kortet.

### Enheder i grafer efter lokation

Hver metrik for en enhed, også for dens porte, dens OID'er og dens SNMP-tabeller, har disse attributter:

| Attribut | Hvad den angiver |
| --- | --- |
| `networkDeviceId`, `deviceName` | Enheden |
| `probeId` | Sonden, der pollede den |
| `siteId`, `siteName` | Den [lokation](/docs/monitor/network-sites), enheden står i |
| `siteCode` | Lokationens kode, når den har en |

Så kan én graf sammenligne dine lokationer, og en lokation, du tilføjer senere, kommer selv med. Vælg `siteName` under **Gruppér efter** i [Metrikudforsker](/docs/telemetry/metrics-explorer) eller i en graf på et dashboard, eller skriv det i [PromQL](/docs/telemetry/promql):

```text title="PromQL"
# Average round-trip time of each site's devices
avg by (siteName) (oneuptime_monitor_ping_round_trip_time)
```

En enhed, du flytter, tæller på sin nye lokation fra sin næste polling, og en lokation, du omdøber, fortsætter som en ny linje under sit nye navn. `siteId` forbliver den samme, så filtrér efter den, hvor et navn kan ændre sig. En enhed uden lokation har ingen af de tre.

### "SNMP failing" er ikke "Down"

En enhed, der svarer på ping, men hvis walk fejler, er **Oppe**, markeret med **SNMP failing**, og begge halvdele betyder noget:

- Den er oppe, fordi noget svarer på den adresse. At farve den rød ville lægge en enhed, der kører fint, ind i din hændelsesoptælling.
- Den er SNMP failing, fordi dens interfaces, inventar og tilstands-OID'er er holdt op med at blive opdateret, næsten altid på grund af loginoplysninger, en deaktiveret SNMP-agent eller en ACL. Intet andet på siden ville fortælle dig, at tallene er frosset.

En enhed, hvis ping og walk begge fejler, er simpelthen **Nede**, så markeringen står kun nogensinde ved siden af en grøn status.

Monitorer skelner mellem de to på samme måde. **Enhed er tilgængelig (ICMP)** vurderer pollingens ping for sig, og en ny netværksenheds-monitor udløser en advarsel, ikke en hændelse, og forbliver online, når SNMP fejler på en enhed, der svarer på ping: se [En ny monitors kriterier](#en-ny-monitors-kriterier).

### Sådan læser du en enheds status

Hvert sted, der viser en enhed — listen Enheder, en lokations Enheder-side, oversigten, kortet — bruger de samme tre afgørelser og de samme tilføjelser ved siden af.

| Afgørelse | Betyder |
| --- | --- |
| **Oppe** | Den seneste polling (ping eller SNMP), eller den bundne monitor, nåede enheden. |
| **Nede** | Den seneste polling (ping eller SNMP), eller den bundne monitor, kunne ikke nå enheden. |
| **Afventer** | Ingen afgørelse: aldrig pollet, polling slået fra, ingen sonde tildelt, ingen monitor bundet, eller den bundne monitor er slået fra eller arkiveret. |

| Tilføjelse | Vises når | Hvad du gør |
| --- | --- | --- |
| **Forældet** | Der er ikke forsøgt nogen polling i et godt stykke længere end enhedens interval. | Kontrollér, at enhedens sonde er online og følger med sin flåde. Mens dens sonde er bagud, beholder enhedens monitorer deres status, indtil dens polling kommer. |
| **Forespørgsler slået fra** | Enhedens polling er slået fra, så intet kontrollerer den: den har ingen status, og dens lokation ser bort fra den. | Slå **Polling Enabled** til igen; enheden har en status igen efter sin næste polling. |
| **Ingen sonde** | Enheden polles af en sonde, men har ingen. | Tildel en sonde, der kan nå den; indtil da poller intet den. |
| **Ingen monitor** | Enheden bruger [tilsidesættelsen med bundet monitor](#tilsidesættelsen-med-bundet-monitor), og intet er bundet. | Bind en monitor, eller skift den tilbage til polling med sonde. |
| **SNMP failing** | Oppe på ping, men det seneste SNMP-walk fejlede. | Kontrollér loginoplysningerne, SNMP-agenten eller en ACL. |
| **Overvågning slået fra** | Overvågningen af den bundne monitor er slået fra, så enheden viser **Afventer** i stedet for den status, monitoren blev efterladt med. | Slå overvågningen af monitoren til igen, eller bind en anden monitor. |
| **Monitor arkiveret** | Den bundne monitor er arkiveret, så enheden viser **Afventer** i stedet for den status, monitoren blev efterladt med. | Gendan monitoren fra arkivet, eller bind en anden monitor. |

Listen **Enheder** har et filter **SNMP** med tre værdier: **OK** (det seneste walk lykkedes), **Fejler** (det seneste walk fejlede) og **Not configured** (kun ping, ingen loginoplysninger eller aldrig pollet). "Hvilke enheder har loginoplysninger, der er holdt op med at virke" er ét klik væk. Listens kolonne **Interfaces (oppe / nede)** viser **Ingen SNMP** i stedet for `0 / 0` for en enhed, der pinges og aldrig walkes: nul fungerende porte ville være en anden påstand, og en forkert. Den viser **Ikke læst**, når **Walk Interfaces** er slået fra, og en streg, når ingen poller enheden.

## SNMP-loginoplysninger og loginprofiler

En enhed walkes med det første brugbare sæt loginoplysninger, der findes i denne rækkefølge, og søgningen stopper ved det første fund:

```mermaid title="Hvilke loginoplysninger et walk bruger"
flowchart TB
    Own{"Loginoplysninger<br/>skrevet<br/>på enheden?"}
    Profile{"En loginprofil<br/>på enheden?"}
    Site{"En standardprofil<br/>på dens lokation?"}
    WalkOwn["Walk med<br/>enhedens egne"]
    WalkProfile["Walk med<br/>den profil"]
    WalkSite["Walk med<br/>lokationens profil"]
    PingOnly["Kun ping"]
    Own --->|"Ja"| WalkOwn
    Own -->|"Nej"| Profile
    Profile --->|"Ja"| WalkProfile
    Profile -->|"Nej"| Site
    Site --->|"Ja"| WalkSite
    Site -->|"Nej"| PingOnly
```

Lokationstrinnet læser enhedens egen lokation og ikke længere: en enhed i en Unit overtager ikke en profil, der er sat på Region'en over den. En lokations standardsonde rækker derimod ned gennem træet, fordi en sonde kopieres til enheden én gang, mens loginoplysninger læses igen ved hver polling; [Netværkslokationer](/docs/monitor/network-sites#overvågningsstandarder) har detaljerne.

**SNMP Port** hører til enheden, ikke til dens loginoplysninger, så den gælder, uanset hvilke af dem enheden walkes med. En enhed, hvis port står på 161, walkes på porten fra den profil, dens loginoplysninger kommer fra, og på 161 uden en profil. Dens side **Indstillinger** viser, hvilken port det er.

### Siden SNMP-loginoplysninger

**Netværk → Indstillinger → SNMP-loginoplysninger** rummer projektets loginprofiler. En profil er ét navngivet sæt — en v1- eller v2c-community string, eller en v3-bruger med sit sikkerhedsniveau, sine protokoller og nøgler — som så mange enheder og lokationer, du vil, peger på. Intet kopieres til enhederne, så det at skifte en community string er én redigering her, og hver enhed, der bruger profilen, får den nye værdi ved sin næste polling.

Hemmeligheder i en profil er krypteret i hvile, og kun roller, der må læse en enheds egne loginoplysninger, må læse dem. En enhed eller lokation, der viser sin profil, viser profilens navn og version, aldrig dens hemmeligheder.

En profil, som en enhed eller lokation stadig peger på, kan ikke slettes: sletningen afvises med en optælling af det, der står i vejen. Flyt de enheder og lokationer til en anden profil, eller ryd profilen på dem, og slet den så.

### Gør en enhed til kun ping igen

På enhedens side **Indstillinger** har **Rediger indstillinger** et afkrydsningsfelt **Ping only — clear this device's own SNMP credentials** i trinnet **SNMP-loginoplysninger**. Det rydder enhedens egen community string og v3-brugernavn, når du gemmer. Det findes, fordi det ikke er indlysende at tømme det rigtige felt: en v3-enhed kan stadig walkes, så længe dens brugernavn findes, uanset hvad du ellers tømmer.

At rydde enhedens egne loginoplysninger rydder ikke en profil. Hvis enheden eller dens lokation stadig nævner en, bliver enheden ved med at blive walket med den; ryd også profilen for kun at få enheden pinget.

### Samlet

Markér enheder på listen **Enheder**, og brug:

- **Set SNMP Credential Profile** / **Clear SNMP Credential Profile**: knyt en profil til en markering, eller tag den af.
- **Switch to Probe Polling**: til enheder med tilsidesættelsen med bundet monitor. Vælg en sonde, og hver markeret enhed pinges derefter efter sin tidsplan og walkes, når den har loginoplysninger. En monitor, der allerede er bundet, forbliver bundet; enhedens status kommer nu fra sonden.
- **Create Ping Monitors**: til enheder med tilsidesættelsen med bundet monitor; opretter en Ping-monitor på hver enheds værtsnavn og binder den, så enheden viser Up eller Down.

Siden **Enheder** viser et banner, når projektet har enheder med tilsidesættelsen med bundet monitor uden noget bundet — enheder, som intet poller, og som intet rapporterer om — og linker til den markering, der retter dem.

### SNMPv3-kontekster

En agent kan svare for flere enheder på én adresse, hver i sin egen SNMPv3-kontekst: et Brocade-chassis med Virtual Fabrics svarer for hver logisk switch i konteksten `VF:` og dens fabric-ID. Tilføj én enhed pr. logisk switch på den adresse, med SNMP v3, og angiv for hver sin **SNMP v3-kontekst** på dens side **Indstillinger**; en enhed uden kontekst forespørges i agentens standardkontekst. Konteksten hører til enheden, ikke til dens legitimationsoplysninger, så den gælder med enhver legitimationsprofil, enheden bruger. Det samme gælder dens **SNMP Port**, medmindre den står på 161.

En sonde fra før SNMPv3-kontekster ville forespørge standardkonteksten i stedet, så indtil den er opdateret, pinger den kun sådan en enhed. Hver SNMPv3-trap nævner også sin kontekst og udløses kun på den enhed, der forespørges i den kontekst; en trap i en kontekst, som ingen enhed forespørges i, logføres som ikke matchet.

## Lokationens standarder for overvågning

En [netværkslokation](/docs/monitor/network-sites#overvågningsstandarder) har to standarder for enhederne i den. Dens **Standardsonde** kopieres til en enhed, der oprettes i lokationen, eller flyttes ind i den, uden egen sonde. Dens **Standardprofil for SNMP-legitimation** læses ved hver polling af en enhed i lokationen, der ikke har egne loginoplysninger. Sæt begge på en lokation, så kan en enhed dér tilføjes alene med sin adresse og derefter pinges og walkes fra sin første polling. Vejledningen om lokationer fortæller, hvor langt ned i lokationstræet hver standard rækker.

## Tilsidesættelsen med bundet monitor

Noget udstyr kan ingen sonde nå eller pinge meningsfuldt: en enhed bag en NAT, en appliance, hvis tilstand bedre vurderes med et HTTP-tjek, en tjeneste, hvis reelle signal er et porttjek. Til dem har **Rediger indstillinger** på enhedens side **Indstillinger** en **Overvågningsmetode**:

| Metode | Hvad den betyder |
| --- | --- |
| **Sonde** | Standarden. Pinges af den tildelte sonde efter dens tidsplan og walkes via SNMP, når den har loginoplysninger. |
| **Bundet monitor** | En eksisterende monitors status er denne enheds status. |

At skifte en enhed til **Bundet monitor** stopper pollingen af den. Sonden, intervallet og pollingkontakten forsvinder fra kortet **Polling & Data Collection**, enhedens gamle pollingresultater ryddes, og dens status kommer fra den monitor, du binder. Det er valgfrit at binde en: indtil du gør det, viser enheden **Afventer**, markeret med **Ingen monitor**.

At skifte tilbage til **Sonde** genopretter pollingen og beder om en sonde. En monitor, der var bundet, forbliver bundet og bliver ved med at advare; den bestemmer bare ikke længere enhedens status.

De fleste enheder har ikke brug for det. Hver sonde-pollet enhed har allerede en tilgængelighedsstatus, så du behøver ikke binde en Ping-monitor for at få en; bind en monitor, når du vil have den monitors hændelser.

## Polling og dataindsamling

Polling ligger på enhedens side **Indstillinger**, på kortet **Polling & Data Collection** (**Rediger Hentning**). Standarderne passer til en ny enhed, så den kræver ingen finjustering:

| Indstilling | Beskrivelse | Standard |
| --- | --- | --- |
| Sonde | Den sonde, der poller enheden. | Sat, når enheden tilføjes |
| Polling Enabled | Sonden poller enheden efter tidsplanen nedenfor. Slå den fra for at sætte pollingen på pause uden at slette enheden. Mens det er slået fra, har enheden ingen status, og dens lokation ser bort fra den. | Til |
| Polling Interval (Minutes) | Hvor ofte sonden poller enheden. Mindst 1 minut. | 5 |
| Walk Interfaces | Walker interfacetabellerne (IF-MIB) ved hver polling: status, båndbredde, udnyttelse og fejl for hver port, plus LLDP- og CDP-naboer til kortet. Mens det er slået fra, har enheden ingen interfacetal. | Til |
| Collect Connected Endpoints | Walker også ARP- og bridge-forwardingtabellerne for at finde det, der er sat i enheden: betalingsterminaler, printere, telefoner, bærbare. Ud fra en ARP-tabel udfylder den også MAC-adressen på enheder, der er registreret på de adresser. Koster ekstra walks pr. polling. | Fra |
| OID Collection Template | En delt, navngivet OID-liste, som enheden indsamler. Redigering af skabelonen ændrer hver tilknyttet enhed ved dens næste polling. | Ingen |
| Device-Specific Health OIDs | Ekstra OID'er, som kun denne enhed indsamler, oven i dem fra dens skabelon. | Ingen |
| Auto-Apply Vendor Health Template | Når enhedens producent genkendes, og dens egen OID-liste er tom, udfyldes listen fra producentens skabelon ved næste polling. | Fra; til for enheder, som discovery importerer |
| Device-Specific SNMP Tables | Ekstra [SNMP-tabeller](#snmp-tabeller), som kun denne enhed walker, oven i dem fra dens skabelon. En tabel med samme nøgle som en skabelontabel erstatter den på denne enhed. | Ingen |

Alt fra **Walk Interfaces** og ned kræver SNMP-loginoplysninger: på en enhed kun med ping bevares de indstillinger og har intet walk at gælde for.

En sonde poller op til `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` enheder ad gangen, 25 som standard, og beder om flere, så snart den har plads, så hver enhed polles med sit interval, uanset hvor stor flåden er. En enheds næste polling regnes fra et halvt minut før den forrige, så den står for tur, når sonden spørger det antal minutter senere, uanset hvornår i minuttet sonden spørger. Når flere enheder står for tur, end sonden kan polle, viser dens **Status** **Bagud**, og dens side viser **Polling af netværksenheder**: [En sonde er bagud](/docs/probe/custom-probe#en-sonde-er-bagud) fortæller, hvad der får den til at indhente det. Sonden poller de enheder, der har ventet længst, først, og en enhed, der venter på sin tur, kaldes ikke offline: dens monitorer beholder deres status, indtil dens polling kommer (se [Én enhed ad gangen](#én-enhed-ad-gangen)).

### Walk af interfaces

Med **Walk Interfaces** slået til og loginoplysninger fundet følger hver polling hvert interfaces driftsmæssige og administrative status, bits ind og ud, udnyttelse og fejl. Det samme walk indsamler LLDP- og CDP-naboerne til kortet. Naboerne og den model, det serienummer og den firmware, der læses fra ENTITY-MIB, ændrer sig kun, når nogen flytter et kabel eller udskifter hardware, så sonden læser dem ved en enheds første polling, derefter én gang i timen og igen ved den første polling, efter at enheden er genstartet eller svarer med et andet systemnavn, en anden beskrivelse eller et andet `sysObjectID`; pollingerne imellem beholder det, den sidst læste. En enhed med **Collect Connected Endpoints** slået til læser sine naboer ved hver polling.

Gør et interface lydløst på enhedens side **Interfaces**, til en laboratorieport eller en forbindelse, der med vilje er taget ud, så forbliver det i inventaret, men falder uden for advarsler og metrikker. Et mislykket walk rydder aldrig halvdelen af det indsamlede: det seneste øjebliksbillede af interfaces bliver stående, og enheden markeres med **SNMP failing**, så ingen forveksler det med et aktuelt.

### Producenternes tilstandsskabeloner

I editoren **Health OIDs** anvender **Vendor Health Template** et færdigt sæt OID'er til enhedens producent. Mange skabeloner leverer også [SNMP-tabeller](#snmp-tabeller), der tilføjes med **Add a Vendor's Tables** i editoren **SNMP-tabeller**.

| Producentskabelon | Tilstands-OID'er | SNMP-tabeller |
| --- | --- | --- |
| Generic (Host Resources MIB) | CPU-belastning, samlet og tilgængelig RAM, load average | CPU-kerner (én række pr. kerne, uanset hvordan platformen nummererer dem) |
| Arista EOS | CPU-belastning, load average, samlet og tilgængelig RAM | — |
| Brocade Fabric OS (SAN switches) | Switchens tilstand, firmwareversion, CPU, hukommelse | Switchens status, sensorer (temperatur, blæsere, strømforsyninger), udskiftelige enheder (FRU'er) |
| Cambium Networks cnMatrix | CPU, RAM, flash, temperatur, forsyningsspænding | Blæsere, PoE-porte, redundant strømforsyning |
| Cambium Networks Enterprise Wi-Fi (cnPilot, XV, XE, XH) | CPU, ledig hukommelse, Wi-Fi-klienter, forbindelse til cnMaestro | Wi-Fi-radioer (bånd, kanal, bredde, sendestyrke, klienter, støjgulv, airtime, tilstand), SSID'er |
| Cisco IOS / IOS-XE | CPU, brugt og ledig hukommelse, temperatur, blæsertilstand, strømforsyningstilstand | — |
| Cisco MDS 9000 (SAN switches) | CPU, hukommelse | Strømforsyninger, moduler, blæserbakker, VSAN'er |
| Dell Force10 / OS9 | CPU, hukommelse | — |
| Extreme Networks EXOS / Switch Engine | CPU, temperatur, alarm for overtemperatur, strømtilstand | Strømforsyninger, blæsere, hukommelse pr. slot, stakmedlemmer |
| Extreme Networks Fabric Engine / VOSS | vIST-session, antal I-SID'er | Fabric-adjacencies (IS-IS) navngivet efter naboen, CPU og hukommelse pr. slot, temperatursensorer, blæsere, strømforsyninger |
| Extreme Networks IQ Engine (HiveOS) Access Points | CPU, hukommelse, Wi-Fi-klienter, temperatur | Wi-Fi-radioer (kanal, sendestyrke, støjgulv), SSID'er |
| Extreme Networks Wireless Controller (XIQ-C, ExtremeWireless) | Access points, aktive access points, Wi-Fi-klienter | Access points (tilstand, klienter, adresse, software), Wi-Fi-radioer (bånd, kanal, bredde, støjgulv, optaget airtime), WLAN'er (SSID, klienter) |
| Fortinet FortiGate | CPU, hukommelse, disk | — |
| HPE / Aruba ProCurve | CPU, samlet og ledig hukommelse | — |
| HPE Aruba Instant (AOS 8) | Klyngenavn, firmwareversion, conductor | Access points (status, model, CPU, hukommelse), Wi-Fi-radioer navngivet efter access point (kanal, sendestyrke, støjgulv, udnyttelse, klienter, tilstand), SSID'er (klienter) |
| HPE Aruba Mobility Controller (AOS 8) | Access points, Wi-Fi-klienter, controllerens rolle | Access points (status, model, AP-gruppe), Wi-Fi-radioer navngivet efter access point (bånd, kanal, sendestyrke, udnyttelse, klienter, tilstand), SSID'er (klienter, access points oppe og nede), processorer, hukommelse |
| Huawei VRP | CPU, hukommelse, temperatur | — |
| Juniper Junos | CPU, hukommelsesbuffer, temperatur | — |
| MikroTik RouterOS | CPU-belastning, temperatur, spænding | — |
| Palo Alto PAN-OS | Management-CPU, sessionsudnyttelse, aktive sessioner | — |
| Sophos Firewall (SFOS / XGS) | Hukommelse, disk, swap, HA-tilstand og peerens tilstand, IPsec-tjeneste, CPU-temperatur (SFOS v22 og nyere) | IPsec-tunneler (status kræver SFOS v20 og nyere), CPU-kerner |
| TP-Link Omada Access Points (EAP) | Wi-Fi-klienter | — |
| Ubiquiti EdgeOS / EdgeSwitch / UniFi Switches | CPU-belastning, samlet og tilgængelig RAM | — |
| Ubiquiti UniFi Access Points | Isoleret tilstand, load average, samlet og tilgængelig RAM | Wi-Fi-radioer (bånd, airtime), SSID'er (bånd, kanal, klienter, sendestyrke, forbindelseskvalitet), CPU-kerner |

Skabelonens OID'er kopieres til enhedens egen liste, hvor du kan beskære eller udvide dem. Når det første walk har identificeret producenten, tilbyder enhedens oversigt den tilsvarende skabelon, så længe den vil tilføje noget, og **Tilføj tilstandstjek** tilføjer den med ét klik. Matchningen læser enhedens `sysObjectID`, og dens `sysDescr`, hvor ét enterprisenummer rummer to operativsystemer: Extreme Fabric Engine på universel hardware rapporterer samme enterprisenummer (1916) som EXOS, og kun dens beskrivelse (`…-FabricEngine (9.0.4.0)`) skiller dem ad. UniFi-access points skilles fra Ubiquitis routere på samme måde (`U6-Pro 6.6.50.15098`), også når ældre firmware svarer med Net-SNMP's gren, og IQ Engine-access points fra de Aerohive-switches, der deler deres gren (`AP230, HiveOS 8.2r1`).

Enheder med **Auto-Apply Vendor Health Template** slået til får skabelonens OID'er og tabeller ved deres første polling: enheder, som en auto-importregel henter ind, og enheder importeret fra **Gennemgå resultater** med kontakten for producentskabelon slået til, hvilket den er, medmindre du slår den fra. For at give mange enheder deres skabelon på én gang, som en fundet flåde fra før kontakten fandtes, markerer du dem på listen **Enheder** og bruger **Anvend producentskabelon** (se [Ændr mange enheder på én gang](#ændr-mange-enheder-på-én-gang)).

At anvende en producentskabelon er en engangskopi, så intet spreder sig, når skabelonen ændres. Til alt ud over en enkelt enhed skal du hellere bruge en **OID Collection Template**; producentskabelonerne tilbydes som udgangspunkt, når du opretter en.

### Skabeloner til OID-indsamling

En **OID Collection Template** (**Netværk → Indstillinger → Skabeloner til OID-indsamling**) er en navngivet OID-liste, som regel opkaldt efter en enhedstype som "Cisco Catalyst 9300", som så mange enheder, du vil, knyttes til. Tilknytningen er levende, ikke en kopi: en enheds OID-liste sættes sammen ved hver polling, så redigering af en skabelon ændrer, hvad hver tilknyttet enhed indsamler ved sin næste polling, uden noget synkroniseringstrin.

Før du bygger en, så tjek, at du har brug for den. Bits ind og ud pr. port, driftsstatus, udnyttelse og fejl pr. sekund indsamles for hver port ved hver polling uden nogen OID'er overhovedet (se [Walk af interfaces](#walk-af-interfaces)), og de kan allerede give advarsler pr. port. Skabeloner er til det, der ikke er pr. port: CPU, hukommelse, temperatur, blæsere, strømforsyninger, BGP-peers.

Hvis du kommer fra Zabbix:

| Zabbix | OneUptime |
| --- | --- |
| Template | OID Collection Template |
| Item | En OID på den skabelon |
| Discovery-reglen "Network interfaces by SNMP" med item-prototyper | Indbygget og altid slået til for interfacetællerne: intet at skrive |
| Trigger | Monitorkriterier |
| Trigger-prototype, én pr. fundet interface | Et kriterie med **Interface** sat til `*`, som spredes ud pr. port |
| Discovery-regel over enhver anden SNMP-tabel (tunneler, radioer, blæsere) med item-prototyper | En [SNMP-tabel](#snmp-tabeller) på skabelonen |
| Trigger-prototype på sådan en tabel | Et kriterie SNMP Table Value eller SNMP Table Row Is Unhealthy med **Row** sat til `*` |
| Værtsgruppe | Etiketter |
| Handlingen "Link template on host discovery" | En auto-importregels **OID Collection Template** |
| Handling på en værtsgruppe ("advar om hver switch") | En [advarselspolitik](#advarselspolitikker) |

En OID på en skabelon indsamles, som den er skrevet, så en OID, der navngiver én række i en tabel (`…ifSpeed.3`), indsamler kun den række, hvad der end står på indeks 3 den dag, der polles. Alt, der er en liste — tunneler, radioer, blæsere, naboer — hører hjemme i en [SNMP-tabel](#snmp-tabeller), som walker hver række og følger rækker, efterhånden som de kommer og går. Interfacedata pr. port behøver ingen af delene: interface-walket registrerer driftsstatus, bits ind og ud pr. sekund, udnyttelse og en samlet fejlrate pr. sekund som serier. Fejl pr. retning, discards, administrativ status og linkhastighed går ind i enhedens interfaceinventar, men er ikke serier og kan ikke give advarsler.

Der er tre måder at knytte enheder til på, og på en flåde, som discovery bliver ved med at finde, betyder den tredje mest:

- Én enhed ad gangen, på enhedens kort **Polling & Data Collection**.
- Samlet, ved at markere enheder på listen **Enheder** og bruge **Set OID Collection Template**. Listens kolonne **Skabelon** viser, hvilke enheder der er knyttet til hvad.
- Automatisk, ved at sætte en OID Collection Template på en auto-importregel, så hver enhed, en scanning importerer, knyttes til i det øjeblik, den oprettes.

En enhed indsamler først sin skabelons OID'er og derefter sine egne **Device-Specific Health OIDs**. Når begge nævner den samme OID, indsamles den én gang, med enhedens navn og beskrivelse som vinder, og skabelonens poster beholder deres plads, så enhedsspecifikke tilføjelser aldrig kan skubbe dem ud.

| Grænse | Værdi |
| --- | --- |
| Tilstands-OID'er, en enhed poller | 200 |
| OID'er på en skabelon | 150 |
| En tilknyttet enheds egne OID'er | 50 |
| En ikke-tilknyttet enheds egne OID'er | 200 |

Grænserne lægges sammen, så en tilknyttet enhed aldrig kan polle mere end 200 OID'er. At gå over er en valideringsfejl, når du gemmer, aldrig en stille afkortning ved polling, og at knytte en enhed, der allerede har mere end 50 egne, afvises med en besked, der siger, hvor mange der skal fjernes.

En skabelon, som enheder stadig er knyttet til, kan ikke slettes. Fjern tilknytningen først, for eksempel med massehandlingen **Clear OID Collection Template**, så en sletning aldrig i stilhed stopper indsamlingen på tværs af en flåde.

### Egne OID'er

Tilføj de OID'er, du vil have indsamlet ved hver polling, på en skabelon eller som enhedsspecifikke tilføjelser:

| Felt | Beskrivelse | Påkrævet |
| --- | --- | --- |
| OID | Den numeriske OID, såsom 1.3.6.1.2.1.1.1.0. | Ja |
| Navn | Et genkendeligt navn til OID'en, såsom sysDescr. | Nej |
| Beskrivelse | Hvad OID'en repræsenterer. | Nej |

Indsamlede værdier vises i grafer på enhedens side **Metrikker**, og kriterierne **SNMP-OID-værdi**, **SNMP-OID findes** og **SNMP-OID-rate (pr. sekund)** advarer om dem. En tæller (Counter32 eller Counter64) vokser kun, så advar på, hvor hurtigt den er vokset siden den forrige polling. OID-vælgeren på de kriterier viser de OID'er, den valgte enhed indsamler, dens skabelons og dens egne, så der er intet at skrive.

Lange OID-lister deles over flere SNMP GET-forespørgsler, så hver passer i ét UDP-datagram. Hvis du holdt dine OID-lister korte, fordi en ældre version rapporterede en enhed, der svarede `tooBig`, som offline, behøver du ikke længere.

### Find OID'er med en SNMP-walk

En enheds side **SNMP-walk**, under **Mere** i dens menu, viser hvert OID, enheden svarer på, med type, værdi og, hvor OneUptime kender MIB'en, navn. Det er den `snmpwalk`, du ellers ville køre fra sondens netværk, kørt af enhedens egen sonde med de loginoplysninger, OneUptime har gemt til den, og som aldrig når din browser.

Skriv et numerisk OID under **Start-OID**, eller tryk på et af startpunkterne under det: **Alt**, **System**, **Interfaces**, **Værtsressourcer** eller **Leverandørspecifik**. Tryk derefter på **Start walk**. Sonden henter walk inden for ti sekunder og sender én forespørgsel ad gangen, højst 1.000 OID'er på højst 45 sekunder, så en walk aldrig oversvømmer enheden. Er der mere at læse, læser **Fortsæt walk** de næste 1.000 fra det sted, hvor den stoppede. En enhed har én walk ad gangen, og dens walks gemmes i to dage.

Hver række fortæller, hvor dens OID er kendt: en værdi, som en leverandørs sundhedsskabelon indsamler, en kolonne i en leverandørskabelons SNMP-tabel, en tæller, som interface-walk allerede viser i diagrammer for hver port, eller et OID under leverandørens MIB. Fra en række:

- **Indsaml** føjer OID'et til enhedens **Device-Specific Health OIDs**: hver polling indsamler det fra den næste, og enhedens side **Metrikker** viser det i et diagram. På en enhed, der er knyttet til en OID Collection Template, kan rækkens menu i stedet føje det til skabelonen, for hver enhed, der bruger den.
- **Opret advarsel** vises, når OID'et indsamles, og åbner en ny netværksenheds-monitor for enheden med ét kriterium på OID'et. En tæller starter på **SNMP-OID-rate (pr. sekund)** og en måler på **SNMP-OID-værdi**, begge over en grænse, du selv sætter; en oppetid advarer under ti minutter (enheden er genstartet), alt andet når det ændrer sig fra den læste værdi.
- **Kopiér OID**, i rækkens menu, kopierer OID'et.

**Download**, ved siden af walkens opsummering, gemmer det, walken læste, som en fil: **snmpwalk-tekst (.txt)**, ét OID pr. linje, som `snmpwalk -On` skriver det, og som ethvert SNMP-værktøj og enhver leverandørsupport kan læse, eller **CSV-regneark (.csv)** med hvert OID's navn, MIB, type og værdi. Filen rummer hvert OID, walken læste, også fortsatte walks, uanset hvad filteret viser, og er opkaldt efter enheden, undertræet og tidspunktet, den blev gemt. Alle, der kan læse enhedens seneste walk, kan downloade den.

En walk, der fejler, siger hvorfor, og hvad du skal kontrollere: en enhed, der ikke svarer (SNMP slået fra, UDP 161 blokeret eller, ved v1 og v2c, en forkert community-streng, som en agent ignorerer uden et ord), en SNMPv3-bruger, -adgangskode eller -protokol, som enheden afviste, eller en del af træet, som loginoplysningernes SNMP-visning udelader. En walk, der stopper undervejs, beholder det, den har læst. En walk kræver tilladelsen **Create Network Device Diagnostic** og en sonde, der er ny nok til SNMP-walks: med en ældre beder siden dig om at opdatere den.

### Walk af mange enheder på én gang

Når én værdi betyder noget på tværs af en hel flåde, for eksempel CPU'en på hver router eller temperaturen på hver switch på en lokation, så kør walk af enhederne samlet i stedet for én enhedsside ad gangen. Markér dem på listen **Enheder**, ved at sætte kryds ved rækker eller markere alle enheder, filtrene matcher, og brug **SNMP-walk** i **Massehandlinger**. Eller tryk på **Sammenlign med andre enheder** i menuen for et OID på en enheds egen side **SNMP-walk**: siden åbner med den enhed valgt og det OID som startpunkt, og du tilføjer resten. Siden findes også under **Netværk → Avanceret → SNMP-walk**, hvor du vælger enheder én for én eller alle enheder med en etiket.

Walk af hver enhed køres, som enhedens egen side kører den: af dens egen sonde, med de SNMP-loginoplysninger, OneUptime har gemt til den (v1, v2c eller v3, fra enheden, dens loginprofil eller dens lokation), højst 1.000 OID'er pr. enhed. Der køres walk af op til 50 enheder ad gangen. Start ved ét OID for at kontrollere den værdi på hver enhed, eller ved et undertræ for at sammenligne, hvad enhederne viser under det. Hver enheds svar vises, så snart det kommer, og siden venter op til fem minutter på den langsomste sonde.

Resultaterne viser hvert OID, som en enhed svarede på, ét OID pr. række:

- **Besvaret af** fortæller, hvor mange af de enheder, hvis walk nåede OID'et, der svarer på det, og folder ud til hver enheds egen værdi. En enhed, hvis walk stoppede ved sin grænse før OID'et, tælles aldrig som en enhed uden det.
- En værdi, som alle enheder læser ens, vises én gang; tal, der er forskellige, vises som det laveste og det højeste, og tekst, der er forskellig, som antallet af forskellige værdier.
- **Kun OID'er, som nogle enheder ikke svarer på**, ved siden af filteret, beholder kun de OID'er, som en del af flåden ikke har.
- **Indsaml på 12 enheder** føjer OID'et til hver enhed, der svarer på det og ikke indsamler det endnu, som **Indsaml** gør på én enhed: én gang pr. enhed, aldrig to gange, og en enhed, der afviser, for eksempel fordi dens liste er fuld, nævnes med årsagen, mens de andre fortsætter. Når de enheder er knyttet til en OID Collection Template, kan rækkens menu i stedet føje OID'et til skabelonen, for hver enhed, der bruger den.

Over resultaterne står hver enhed, hvis walk ikke blev fuldført, med årsagen og hvad der skal rettes: ingen sonde, ingen SNMP-loginoplysninger, afviste loginoplysninger, intet svar eller ingen rapport fra dens sonde. En enheds navn åbner dens egen side **SNMP-walk** på denne walk af den, hvor **Fortsæt walk** læser videre, og **Opret advarsel** åbner en ny monitor. **Download CSV** gemmer hvert OID fra hver enhed i én fil, med enhedens navn i første kolonne. Sidens adresse gemmer enhederne og OID'et, så en genindlæsning eller et delt link åbner den samme walk, og walkene gemmes i to dage.

### SNMP-tabeller

Noget af det, en enhed ved, er en liste: én række pr. IPsec-tunnel, Wi-Fi-radio, SSID, fabric-nabo, blæser eller strømforsyning. En SNMP-tabel defineres af sine kolonner, og hver række walkes ved hver polling, så en tunnel, der tilføjes, omdøbes eller slettes, følges, uden at nogen redigerer noget.

| Felt | Hvad det gør |
| --- | --- |
| Navn og nøgle | Hvad tabellen hedder. Nøglen (bogstaver, cifre og understreger, dannet ud fra navnet, når den står tom) er det, kriterier, metrikker og skabelonvariabler bruger, så det at omdøbe en tabel aldrig ødelægger en advarsel. |
| Type | Hvad rækkerne er: VPN-tunneler, Wi-Fi-access points, Wi-Fi-radioer, Wi-Fi-SSID'er, routingnaboer, hardware eller generisk. Wi-Fi-typerne fodrer enhedens [Wi-Fi-side](#fanen-wi-fi). |
| Kolonner | Kolonne-OID'erne, der skal indsamles (tabelpostens OID plus kolonnenummeret, såsom `1.3.6.1.4.1.2604.5.1.6.1.1.1.1.9` for status på en Sophos-tunnel), hver med et navn og eventuelt en enhed, en rolle (status, bånd, kanal, kanalbredde, sendestyrke, klienter, støjgulv, udnyttelse, SSID), værdietiketter og sunde værdier. |
| Rækkenavne | Valgfrie kolonner, hvis værdier navngiver hver række, såsom en tunnels forbindelsesnavn. Uden dem navngives rækker efter deres indeks. Et navn kan komme fra en søstertabel, der deler indekset (Fabric Engine navngiver IS-IS-adjacencies ud fra `rcIsisAdjHostName`), eller fra en overordnet tabel, hvis indeks indleder denne tabels (Aruba Instant navngiver hver radio efter dens access point). En tabel, der er indekseret efter et navn (ArubaOS indekserer sine SSID'er efter SSID'en), navngives efter sit afkodede indeks. |
| Rækkegrænse | Hvor mange rækker der gemmes: 100 som standard, højst 250. |

Tal læses som tal, og tekst, der starter med et tal, læses som det tal (`"36"`, `"-95 dBm"`, `"80MHz"`), fordi mange producenter lægger tal i strenge. Sæt en kolonnes værditype til **Text only** for værdier, der kun ser numeriske ud. **Value labels** gør koder til ord (`0=inactive, 1=active`): den rå værdi er stadig det, der vises i grafer og sammenlignes, etiketten er det, der vises. **Healthy values** (`1`) siger, hvilke værdier der betyder, at alt er godt: de farver rækken på enhedens side **SNMP-tabeller** og driver kriteriet **SNMP-tabelrække er usund**.

Nogle kolonner i producentskabeloner **justerer** også det tal, de læser, til MIB'er, der gemmer en værdi i en enhed for sig: ArubaOS rapporterer sendestyrken fordoblet (læst × 0.5), Aruba Instant støjgulvet uden fortegn (× −1), Aerohive støjgulvet plus 256 (− 256) og Extremes controller kanalbredden i trin på 20 MHz (× 20). Det justerede tal er det, der vises, sættes i grafer og sammenlignes, så **Noise Floor Større end -80** betyder det samme hos hver producent, og tabeleditoren viser regnestykket under kolonnen.

Tabeller kommer fra en [OID Collection Template](#skabeloner-til-oid-indsamling), delt af hver tilknyttet enhed (op til 10 tabeller), eller fra enheden selv under **Device-Specific SNMP Tables** (op til 10 mere). De flettes efter nøgle ved hver polling, skabelonen først, og en enhedstabel med samme nøgle erstatter skabelonens. Begge editorer tilbyder **Add a Vendor's Tables**.

Sonden walker hver kolonne som et undertræ inden for et budget på 30 sekunder, som alle tabeller på enheden deler. En tabel, der ikke kan walkes, siger hvorfor og får aldrig pollingen til at fejle: enhedens side **SNMP-tabeller** beholder dens seneste gode rækker og siger, at det seneste walk fejlede, mens kriterier kun vurderer, hvad dette walk producerede, så en timeout aldrig læses som en tom tabel. Hver numerisk celle registreres som metrikken `oneuptime.monitor.snmp.table.value` med attributterne `snmpTableKey`, `snmpTableName`, `snmpTableColumn`, `snmpTableColumnOid`, `snmpTableRow` og `snmpTableRowIndex`, så et dashboard kan vise hver tunnels status eller hver radios sendestyrke i en graf, og en metrik-monitor kan gruppere efter `snmpTableRow`.

### Fanen Wi-Fi

En enhed, hvis walk omfatter en Wi-Fi-tabel — access points, radioer eller SSID'er, som Wi-Fi-producentskabelonerne medbringer dem — får en side **Wi-Fi**. Den åbner med access points oppe (på en controller), radioer tændt, klienter og SSID'er og viser derefter hvert access point, en controller styrer, med dets tilstand, radioer og klienter; hver radio med bånd, kanal, frekvens, kanalbredde, sendestyrke, klienter, støjgulv og airtime; og hver SSID med dens bånd og klienter. Kolonner findes efter deres rolle, så enhver producents tabeller, der mærker deres kolonner, vises på samme måde.

Producenterne fordeler disse oplysninger forskelligt, og siden samler dem igen:

- Frekvensen udledes af båndet og kanalen med 802.11-kanalplanen (2.4, 5 og 6 GHz). En controller, der rapporterer frekvensen, hvor dens MIB siger kanal (Extremes), læses omvendt.
- En radio, der ikke rapporterer noget bånd, placeres efter sin kanal: 1 til 14 er 2.4 GHz, 32 til 177 er 5 GHz, og et nummer, som kun 6 GHz bruger (37, 53, 181…), er 6 GHz.
- UniFi rapporterer kanal, sendestyrke og klienter pr. SSID: en radio henter dem fra SSID'erne på sit bånd.
- Aruba tæller klienter pr. radio: et access points klienter er dets radioers.
- Et interface, der ikke udsender noget netværk (IQ Engine viser hvert interface, med N/A for dem), vises ikke som SSID.
- Et netværk, som et access point kører for sig selv, er ikke et SSID, så det bliver hverken vist eller talt med: UniFis trådløse mesh-forbindelse (`vwire-…`) og dets netværk til at adoptere nye UniFi-enheder (`element-…`) samt en Extreme-controllers WDS- og mesh-tjenester. Et skjult SSID, du selv har oprettet, vises som alle andre.

På en enhed, der endnu ikke rapporterer Wi-Fi, nævner siden dens producents skabelon, matchet ud fra den seneste polling på samme måde som automatisk anvendelse, og anvender den med **Anvend skabelon**; radioerne dukker op efter næste polling.

### Understøttede Wi-Fi-producenter

Hvad hver Wi-Fi-producent rapporterer via SNMP, og hvad kun dens cloud har:

| Producent | Access points og controllere | Producentskabelon | Læst via SNMP | Kræver producentens cloud-API (ikke bygget) |
| --- | --- | --- | --- | --- |
| Cambium Networks | Enterprise Wi-Fi-access points (cnPilot, XV, XE, XH) | Cambium Networks Enterprise Wi-Fi (cnPilot, XV, XE, XH) | Hver radios bånd, kanal, bredde, sendestyrke, klienter, støjgulv, airtime og tilstand; SSID'er; CPU, hukommelse | Flådevisninger i cnMaestro |
| Ubiquiti UniFi | UniFi-access points (UAP, U6, U7, UK) | Ubiquiti UniFi Access Points | Hver radios bånd og airtime; hver SSID's kanal, klienter og sendestyrke; CPU pr. kerne, hukommelse | Data pr. klient og visninger pr. site i UniFi Network-applikationen |
| HPE Aruba | Instant-klynger (AOS 8), gennem deres virtuelle controller | HPE Aruba Instant (AOS 8) | Hvert access points status, CPU og hukommelse; hver radios kanal, sendestyrke, støjgulv, udnyttelse, klienter og tilstand; SSID'er med klienter | — |
| HPE Aruba | Mobility Controllers (AOS 8) | HPE Aruba Mobility Controller (AOS 8) | Hvert styret access points status; hver radios bånd, kanal, sendestyrke, udnyttelse og klienter; SSID'er med klienter; controllerens CPU og hukommelse | — |
| HPE Aruba | Access points på AOS 10, styret af Aruba Central | — | Tilgængelighed (ping) | Radioer, SSID'er og klienter: Aruba Central-API'et |
| Extreme Networks | IQ Engine-access points (HiveOS) | Extreme Networks IQ Engine (HiveOS) Access Points | Hver radios kanal, sendestyrke og støjgulv; SSID'er; CPU, hukommelse, klienter, temperatur | Klient- og flådevisninger i ExtremeCloud IQ |
| Extreme Networks | ExtremeCloud IQ Controller (tidligere Extreme Campus Controller) og ExtremeWireless-controllere | Extreme Networks Wireless Controller (XIQ-C, ExtremeWireless) | Hvert access points tilstand og klienter; hver radios bånd, kanal, bredde, støjgulv og optaget airtime; WLAN'er med klienter | — |
| TP-Link | Omada-access points (EAP) | TP-Link Omada Access Points (EAP) | Antallet af klienter, på firmware med TP-Links EAP-klient-MIB | Radioer, kanaler og SSID'er: Omada Controller-API'et |
| Juniper | Mist-access points | — | Tilgængelighed (ping); access points, der går op og ned, gennem Mists webhooks | Alt andet: Mists cloud-API |

Skabelonerne matches ud fra hver enheds `sysObjectID` og `sysDescr`, så automatisk anvendelse, **Match hver enheds producent** i massehandlingen **Anvend producentskabelon** og Wi-Fi-siden vælger dem uden at få besked, undtagen TP-Links, som du selv anvender. Sådan slår du SNMP til, pr. producent:

- **Cambium**: i cnMaestro sættes SNMP pr. AP-gruppe (Configuration → Wi-Fi Profiles → AP Groups → Management → SNMP), med et v2c-community eller en v3-bruger. Tilføj hvert access point.
- **Ubiquiti UniFi**: slå SNMP til i UniFi Network-applikationen, som sætter det på de enheder, den styrer. Tilføj hvert access point.
- **HPE Aruba Instant**: slå SNMP til for klyngen, og tilføj dens virtuelle controllers adresse som én enhed; den svarer for hvert access point.
- **HPE Aruba Mobility Controller**: tilføj controlleren; campus-access points svarer ikke selv på SNMP.
- **Extreme IQ Engine**: slå SNMP til i den netværkspolitik, som ExtremeCloud IQ sender til access points, og tilføj hvert access point.
- **Extreme Wireless Controller**: slå SNMP til i controllerens administrationsindstillinger, og tilføj controlleren.
- **TP-Link Omada**: slå SNMP til for sitet i Omada Controller (Network Config → SNMP), tilføj access points, og anvend skabelonen fra deres side Indstillinger eller med **Anvend producentskabelon**.
- **Juniper Mist**: Mist-access points svarer ikke på SNMP. Tilføj dem som enheder kun med ping for tilgængeligheden, og send Mists webhook `device-updowns` til en [monitor for indgående forespørgsler](/docs/monitor/incoming-request-monitor) for at gøre et access point, der går offline, til en hændelse.

En controllers tabel gemmer op til 250 rækker: på en controller med mere end 250 access points eller radioer vises resten ikke, og tabellen siger det. Dens antal af access points og klienter er tilstands-OID'er, så de tæller det hele.

### Transceivere

SFP-, SFP+-, SFP28- og QSFP-optikken i en enheds porte læses ved hver polling, der walker interfaces: der er intet at slå til og ingen skabelon at anvende. For hvert optikmodul gemmer OneUptime:

- Hvad det er: producent, varenummer, serienummer, revision, type og bølgelængde, som modulet rapporterer dem. Tredjepartsmoduler (FS.com, FLEXOPTIX, Carritech og resten) læses på samme måde som switchproducentens egne.
- Dets målinger: temperatur, forsyningsspænding, laserens biasstrøm og sendt og modtaget effekt, fra dets digitale optiske overvågning (DOM, også kaldet DDM). Et QSFP-modul rapporterer effekt og bias pr. lane.
- Enhedens egne tærskler: de lave og høje advarsels- og alarmgrænser, som switchen rapporterer for hver måling. Et modul vurderes mod dem og intet andet; OneUptime opfinder aldrig egne grænser.
- En måneds modtaget effekt: døgngennemsnittet for den svageste lane over de seneste 30 dage. Et snavset stik, en bøjet fiber eller et modul, der slides, viser sig her uger før, forbindelsen falder.

Enhedens side **Interfaces** åbner med et kort **Transceivere**: problemerne først, derefter én række pr. modul med dets port, hvad det er, en status i ord og dets målinger. En måling forbi en tærskel farves og navngives (**Lav alarm**, **Høj advarsel**), og en lille graf over månedens modtagne effekt står ved siden af RX-værdien; et QSFP-moduls række viser dets værste lane. Klik på en række for at se hver lane mod hver tærskel, udviklingen i modtaget effekt med den bedste dag og modulets identitet. En enhed, der ikke rapporterer nogen optik, med kun kobberporte eller en agent, der ikke eksponerer dem, viser slet intet kort.

| Status | Betyder |
| --- | --- |
| Sund | Hver måling, som enheden har tærskler for, ligger inden for dem. |
| Advarsel | En måling er ved eller forbi en advarselstærskel. |
| Alarm | En måling er ved eller forbi en alarmtærskel, eller enheden melder signaltab eller senderfejl. |
| Ikke registreret | Porten havde et modul og rapporterer ikke længere noget, mens porten stadig er aktiveret. Siden nævner stadig, hvad der sad der. |
| Ingen tærskler | Modulet rapporterer målinger, men enheden rapporterer ingen grænser at vurdere dem efter. Advar om dem med **SNMP-transceiver-måling**. |
| Registreret | Modulet rapporterer slet ingen diagnostik: almindeligt for kobber-SFP'er og direct-attach-kabler. |
| Port deaktiveret | Porten er lukket, så dens laser er slukket med vilje: dens målinger vises, men vurderes aldrig. |

Enhedens `sysObjectID` vælger, hvor målingerne kommer fra: producentens egen tabel først, hvor den indeholder det, standardtabellen ikke har, og ENTITY-SENSOR-MIB som reserve.

| Enheder | Læst fra | Tærskler |
| --- | --- | --- |
| Cisco | CISCO-ENTITY-SENSOR-MIB, matchet til porte gennem ENTITY-MIB | Ja |
| Arista | ENTITY-SENSOR-MIB, med tærskler fra ARISTA-ENTITY-SENSOR-MIB | Ja |
| Juniper | JUNIPER-DOM-MIB, med målinger pr. lane for moduler med flere lanes | Ja |
| HPE Comware og H3C | HH3C-TRANSCEIVER-INFO-MIB | Ja |
| HPE Aruba ProCurve / ArubaOS-Switch | HP-ICF-TRANSCEIVER-MIB | Ja |
| MikroTik RouterOS | MIKROTIK-MIB (`mtxrOpticalTable`), med flag for signaltab og senderfejl | Nej |
| Cambium Networks cnMatrix (4.5 og nyere) | CAMBIUM-NETWORKS-TRANSCEIVER-MIB | Nej |
| Brocade Fabric OS | FA-EXT-MIB (`swSfpStatTable`), læst som tekst: `-inf` betyder intet lys | Nej |
| Alle andre enheder | ENTITY-SENSOR-MIB (RFC 3433), matchet til porte gennem ENTITY-MIB | Nej |

Den første polling læser alt. Senere pollinger læser kun det, der ændrer sig — målingerne og de serienumre, der afslører et udskiftet modul — og resten (tærskler, identitet, hvilket modul der sidder i hvilken port) læses igen, når et modul sættes i, tages ud eller udskiftes, og mindst én gang i timen. En enhed uden nogen af disse MIB'er koster én forespørgsel pr. afprøvet MIB. Læsningen har sit eget budget på 20 sekunder, og en læsning, der får timeout eller afbrydes, beholder enhedens seneste gode moduler i stedet for at melde dem væk.

Et modul, der mangler i en aktiveret port, vises straks som **Ikke registreret** på siden og tæller som manglende for advarsler efter to pollinger i træk, så en agent, der svarer tomt én gang, ikke kalder nogen ud. Et modul, der trækkes ud af en lukket port, glemmes simpelthen, og et lydløst interface beholder sit modul på siden, men giver aldrig advarsler.

Hver måling er også en enhedsmetrik, én serie pr. port og lane, i de enheder, siden viser: `oneuptime.monitor.snmp.transceiver.temperature` (°C), `oneuptime.monitor.snmp.transceiver.voltage` (V), `oneuptime.monitor.snmp.transceiver.bias.current` (mA), `oneuptime.monitor.snmp.transceiver.tx.power` og `oneuptime.monitor.snmp.transceiver.rx.power` (dBm), med attributterne `interfaceName`, `interfaceIndex` og `lane`. Et dashboard kan vise en forbindelses lys over måneder, og en metrik-monitor kan advare om det.

En undersøgelse fra OneUptime AI af en hændelse eller advarsel fra en netværksenheds-monitor starter med optikken i de berørte porte: stadig registreret eller ej, hver måling mod enhedens tærskler og de seneste ugers modtagne effekt. AI'en kan også læse enhver enheds optik, når du spørger om den.

### Enhedsidentitet

Efter det første vellykkede walk læser OneUptime SNMPv2-systemgruppen og, hvor enheden understøtter det, ENTITY-MIB og udfylder enhedens post: systemnavn, beskrivelse, placering, kontakt, oppetid, producent, model, serienummer og firmwareversion. På FortiGate-, Juniper-, MikroTik- og Sophos-enheder læser én ekstra forespørgsel det, ENTITY-MIB lader stå tomt, fra producentens egen MIB. Producentens enterprise-OID (`sysObjectID`) er enhedens fingeraftryk: den navngiver producenten og vælger den tilsvarende producentskabelon. De samme oplysninger vises i [inventaret](/docs/inventory/cmdb-sync#aktivattributter-for-netværksenheder) sammen med alle dine andre aktiver.

En enhed kun med ping beholder det navn og den adresse, du, eller en discovery-scanning, gav den. Det, dens egen polling ikke har læst, får den fra discovery:

- Det systemnavn, den beskrivelse, `sysObjectID`, placering, kontakt, model, serienummer, firmware og softwareversion, som den seneste [discovery-scanning](#find-enheder-med-en-netværksscanning) af dens adresse læste over SNMP, og de reverse-DNS- og NetBIOS-navne, den fandt.
- Dens MAC-adresse, fra ARP-tabellen i en gennemgået router på dens site, eller ellers fra den første Ethernet-port, som den scanning læste.
- For en enhed, der polles på et DNS-navn, den adresse, dens sonde slog navnet op til.

De gemmes ved siden af enhedens egne felter, skrives aldrig ind i dem, og hver scanning, router-walk eller polling, der læser en af dem igen, opdaterer den. En scanning læser en værts MAC-adresse, model, serienummer, firmware og softwareversion med nogle få anmodninger mere efter dens systemgruppe, i højst fem sekunder pr. vært. En vært, der holder op med at svare på dem, tæller stadig som en, der har svaret, og det, scanningen ikke kunne læse, beholder sin seneste værdi. Enhedens oversigt og dens element i inventaret viser, hvilken scanning, router eller sonde der læste hver værdi, og hvornår. En værdi, du har gemt på enheden, erstattes aldrig. Når en scanning finder en anden maskine på enhedens adresse, for eksempel et DHCP-lease, der er flyttet, siger oversigten det, og intet af det, den scanning læste der, bruges. Kolonnen **Vendor / Model** på listen **Enheder** viser den producent, enhedens oplysninger angiver, og listens filter **Leverandør** og kolonnens sortering finder hver enhed efter den producent, kolonnen viser, uanset om den er gemt på enheden, læst af dens polling eller en scanning eller angivet af dens netværkscontroller eller listen over opdagede enheder.

En Meraki-switch, et Meraki-adgangspunkt eller en Meraki-appliance giver hverken serienummer eller firmware over SNMP: når enheden polles direkte, svarer den på systemgruppen og interfacetabellerne, som giver dens model og dens MAC-adresse, og intet andet. Når en [Meraki-forbindelse](/docs/monitor/network-traffic#cisco-meraki-uden-netflow) læser dens organisation, henter enheden dem, og alt andet, dens polling lader stå tomt, fra Meraki-dashboardet, og dens kort **Inventar** nævner forbindelsen i en række **Meraki**.

For at læse en enhed igen nu trykker du på **Opdater** på dens kort **Inventar**. Dens sonde poller den inden for et minut, og dens Meraki-forbindelse læser organisationen igen. Kortet fortæller, hvornår den nye aflæsning er landet, eller at sonden ikke kunne nå enheden. **Opdater** findes for dem, der må redigere netværksenheder, på en enhed, som en sonde poller, eller som en Meraki-forbindelse beskriver. Når den nye aflæsning er landet, viser enhedens tilstand og dens kort **Enhedsoplysninger** den også. Hvis kun Meraki-dashboardet stadig ikke er læst tre minutter senere, siger kortet det, med et link til Meraki-forbindelsen på netværkets side **Trafik**, hvis række fortæller hvorfor.

## Find enheder med en netværksscanning

I stedet for at tilføje enheder én ad gangen kan du scanne et adresseområde fra en sonde og importere det, der svarer.

```mermaid title="Fra en scanning til pollede enheder"
flowchart TB
    Scan["Discovery-scanning<br/>på en sonde"]
    Ping["Ping hver adresse<br/>i området"]
    Check{"Scanningsmetode?"}
    Read["Læs hver værts navn og<br/>producent via SNMP"]
    Found["Fundne værter"]
    Review["Review Results:<br/>vælg og importér"]
    Rules["Auto-importregler:<br/>importerer af sig selv"]
    Devices["Enheder, pollet af<br/>scanningens sonde"]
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
### Åbn Opdagelse
Gå til **Netværk → Opdagelse**, og klik på **Start scanning**. **Discover Devices** på Netværk-**Oversigt** åbner den samme formular.

### Sig, hvad der skal scannes
Skriv området i **Scanmål**, kontrollér **Sonde**, og vælg **Scanningsmetode**: **ICMP (ping)**, som en ny scanning starter på, eller **SNMP**.

### Tilføj loginoplysninger at prøve
Kun en SNMP-scanning beder om loginoplysninger: vælger du **SNMP**, kommer trinnet **SNMP-loginoplysninger** til, med de sæt loginoplysninger, der skal prøves. En [ICMP-scanning](#icmp-scanninger) har intet andet trin, og **Start scanning** står på første side.

### Start scanningen
Klik på **Start scanning**. Sonden scanner området og rapporterer, hvor mange værter den scannede, og hvor mange der svarede: hvor mange der svarede på SNMP, eller, ved en ICMP-scanning, hvor mange der svarede på ping. For at scanne området igen senere skal du klikke på **Kør igen** på scanningen.

### Importér det, den fandt
Klik på **Gennemgå resultater** på scanningen, vælg de værter, der skal importeres, og klik på **Næste**. Vælg, hvor ofte de tjekkes, og om hver får en monitor, og importér dem så; se [Import af det, en scanning fandt](#import-af-det-en-scanning-fandt).
:::

| Felt | Beskrivelse | Påkrævet |
| --- | --- | --- |
| Scanmål | De adresser, der skal scannes, i [CIDR- eller oktetområdenotation](#notation-for-scanmål). | Ja |
| Sonde | Den sonde, der kører scanningen. Den skal kunne nå området direkte. På OneUptime Cloud skal det være en af dine egne: OneUptimes sonder på internettet kører ikke scanninger. Et projekt med præcis én brugerdefineret sonde starter med den. Et projekt uden egen sonde får det at vide, med **Tilføj en sonde** ved siden af feltet. | Ja |
| Scanningsmetode | **ICMP (ping)** pinger hver adresse i området og viser, hvad der svarer, uden loginoplysninger: en [ICMP-scanning](#icmp-scanninger). **SNMP** pinger også og spørger derefter hver vært, der svarer, om dens navn og producent. En ny scanning starter på **ICMP (ping)**; **Rediger** ændrer det senere, og scanningen kører igen. | Ja |
| Loginoplysninger, der skal prøves | Det andet trin i en SNMP-scanning: de sæt loginoplysninger, der skal prøves, i rækkefølge. Hver vært spørges med hvert sæt, indtil ét svarer, så tilføj ét sæt pr. gruppe af enheder, der deler version og community eller v3-bruger. **Tilføj flere loginoplysninger** tilføjer ét. | Når metoden er SNMP |

Foldet sammen under **Flere felter** på første trin, til de scanninger, der har brug for dem:

| Felt | Beskrivelse | Standard |
| --- | --- | --- |
| Navn | Hvad scanningen er til, så du kan skelne den fra andre scanninger. Listen viser scanmålet, når dette er tomt. | Tom |
| Slå Windows-navne op (NetBIOS) | Spørg hver vært uden SNMP-systemnavn om dens NetBIOS-navn, dens Windows-computernavn, over UDP 137. Det navn vinder over værtens reverse DNS-navn. Kun private adresser og brugerdefinerede sonder; se [Sådan navngives fundne enheder](#sådan-navngives-fundne-enheder). | Til |
| Navngiv enheder efter deres korte værtsnavn | Navngiv importerede enheder efter den første del af et fuldt kvalificeret værtsnavn: `core-sw-01` i stedet for `core-sw-01.corp.example.com`. | Fra |
| Gentag denne scanning | Kør scanningen igen med et interval, **Interval for ny scanning (minutter)**, på mindst 15 minutter, for at holde discovery i gang; se [auto-importregler](#importér-automatisk-med-auto-importregler). Værter, som en gentaget scanning finder, venter på din gennemgang, medmindre en auto-importregel matcher dem. Slået fra viser scanningen **Efter behov** og kører igen, hver gang du klikker på **Kør igen**. | Fra |

### Notation for scanmål

Scanmålet tager to notationer, begge kun IPv4. CIDR er ét sammenhængende subnet:

```text
192.168.1.0/24
10.0.5.0/28
```

Netværks- og broadcastadresserne springes over, så et `/24` scanner 254 værter. `/31` og `/32` har ingen netværks- eller broadcastadresse at springe over, så hver adresse i dem scannes.

I et oktetområde må hver af de fire oktetter være et inklusivt område `low-high` i stedet for ét tal:

```text
10.16-22.0-255.51-66
10.48-50.0-255.51-66
192.168.1.10-40
10.0.0.5
```

Hver adresse i resultatet scannes, og ingen behandles som en netværks- eller broadcastadresse, fordi der ikke er nogen præfikslængde at udlede den fra: `10.0.0.0-255` omfatter `10.0.0.0` og `10.0.0.255`.

- Hver oktet er et tal fra 0 til 255, eller et område, hvis nedre grænse kommer først. `10.22-16.0.1` afvises som et omvendt område i stedet for i stilhed at scanne ingenting.
- En enkelt adresse (`10.0.0.5`) scanner præcis den vært.
- Én scanning dækker højst 32.768 adresser. Et større mål afvises, når du gemmer scanningen: del det op i flere scanninger, eller indsnævr områderne.

Mål kontrolleres, når scanningen gemmes, så en tastefejl vises på formularen i stedet for minutter senere som en mislykket scanning.

Oktetområder findes til netværk, der ikke er formet som CIDR-blokke. `10.16-22.0-255.51-66` scanner `.51` til `.66` i hvert `/24` fra `10.16` til `10.22`: 28.672 adresser. Skrevet i CIDR kræver det 1.792 scanninger, og den mindste CIDR-blok, der indeholder det (`10.16.0.0/13`), er 512k adresser, hvoraf 95 % ikke er værd at afsøge.

### Hvad en scanning importerer

Hver vært, en scanning finder, importeres som en sonde-pollet enhed med scanningens sonde tildelt og polling slået til, så den har en status fra sin første polling. Det, der adskiller værterne, er det, de har med:

- Værter, der svarede på SNMP, importeres med den adresse, der svarede, som værtsnavn, navnet valgt som beskrevet nedenfor, og de loginoplysninger, der svarede, så en v3-scanning importerer enheder, der er klar til v3-walk og straks begynder at indsamle interfaces og inventar.
- Værter, der svarede på ping, men ikke på SNMP — hver vært, en [ICMP-scanning](#icmp-scanninger) finder, og de værter, en SNMP-scanning ikke kunne identificere — importeres uden loginoplysninger. Sonden pinger dem efter deres tidsplan; tilføj loginoplysninger senere, på enheden eller som en profil på den eller dens lokation, og den samme sonde begynder også at walke dem.

En vært, der allerede er registreret som enhed, er markeret **Allerede tilføjet** og importeres aldrig to gange. En vært matches med den enhed, scanningens sonde kender: en enhed, den poller, ellers den eneste med adressen på en lokation, hvor den poller enheder eller er standardsonde. Hver filial kan have sin egen `10.0.0.5`, så en enhed på en anden lokation med samme adresse får ikke en vært til at vise **Allerede tilføjet**. En sonde, der ikke poller noget og ikke er standardsonde på nogen lokation, matcher den eneste enhed i projektet med adressen. Når mere end én enhed har adressen, siger værtens række, hvilken den er og hvorfor, eller hvorfor sonden ikke kan skelne dem, med links til enhederne. Når sonden ikke kan se, hvilken af to enheder med adressen den fandt, viser værten **Allerede tilføjet** og kan ikke vælges: Giv den rigtige enhed dens monitor fra enhedens egen side. Polling giver hver importeret enhed en status; for at høre, når en går ned, giver du den en monitor: vælg **En monitor for hver enhed**, når du importerer, eller lad en [advarselspolitik](#advarselspolitikker) give én til hver enhed, den dækker. En registreret vært, der allerede har en monitor, viser i stedet **Allerede overvåget** med et link til monitoren. En vært uden monitor kan markeres igen for at give den en: importen giver enheden skabelonens monitor og ændrer intet andet ved den.

Når de værter, du importerer, omfatter SNMP-værter, tilbyder trinnet **Overvågning** i importen kontakten **Anvend hver SNMP-værts producentskabelon ved første polling (anbefalet)**, slået til som standard: hver importeret SNMP-enhed får den [producentskabelon](#producenternes-tilstandsskabeloner), der passer til det, dens første walk rapporterer, dens tilstands-OID'er og SNMP-tabeller, ligesom enheder, som en auto-importregel henter ind. En enhed, hvis producent ikke har nogen skabelon, forbliver, som den er. Slå kontakten fra for en batch, der skal starte uden.

### Import af det, en scanning fandt

**Gennemgå resultater** åbner scanningens værter, dem den har fundet indtil nu, hvis den stadig kører, i en dialog, der importerer dem i tre trin:

1. Trinnet **Vælg enheder** viser hver vært under det navn, dens enhed får, med dens adresse og producent; alle værter, der endnu ikke er tilføjet, er markeret fra start, og en vært, der allerede er tilføjet uden en monitor, kan også markeres for at give den en: den viser så **Får en monitor**. Søg efter navn, DNS-navn, adresse eller producent, eller skriv et subnet (`10.48.11.0/24`) eller et oktetområde (`10.48.11-12.0-255`) for at vise værterne i det. **Svar** (**SNMP** eller **Ingen SNMP**) og **Navn** (**Navngivne** eller **Kun adresse**) indsnævrer listen yderligere. Afkrydsningsfeltet over listen markerer eller fjerner markeringen af alle viste værter på alle sider, og kun de markerede værter, listen viser, importeres.
2. Trinnet **Overvågning** spørger med **Tjek hvert**, hvor ofte scanningens sonde tjekker enhederne, hvilket bliver hver enheds **Polling Interval (Minutes)**, og hvem der hører om det, når en går ned. **Kun status** importerer dem med en status og uden monitor. **En monitor for hver enhed** giver hver en monitor fra den skabelon, du vælger under **Monitorskabelon**: monitoren fra en netværksenhedsskabelon læser enhedens forespørgsler, monitoren fra en Ping-, IP-, Port- eller NTP-skabelon tjekker enhedens egen adresse fra scanningens sonde efter skabelonens plan, og monitoren fra en Websted-, API- eller SSL-certifikatskabelon tjekker skabelonens URL på samme måde, med hver enheds adresse som vært og med skema, port, sti og forespørgselsstreng, som de står i den. Skabeloner af andre typer kan ikke tjekke en enhed og vises ikke; **Administrer skabeloner** åbner dine skabeloner i en ny fane, og en skabelon, du tilføjer der, står på listen, når du kommer tilbage. Før importen viser trinnet, hvad hver af skabelonens kontroller udløser: en hændelse, en advarsel eller kun monitorens status. Kontrollerne i en netværksenhedsskabelon, der læser et SNMP-walk, står under **Kun SNMP-enheder**, fordi værter, der kun svarede på ping, pinges, men ikke walkes, før de har SNMP-loginoplysninger; når alle værter kun svarede på ping, samles de kontroller på én linje. Skabelonen **Network device alert pack (recommended)** tilbydes først, og et projekt, der ikke har den endnu, får den, når du importerer. Oversigten ved siden af valgene siger, hvad importen vil oprette, også hvor mange enheder dit abonnement ikke har plads til at overvåge, og tæller de allerede tilføjede enheder, der får en monitor, separat fra de nye.
3. Trinnet **Importér** tæller enheder og monitorer hver for sig, efterhånden som hver oprettes, findes i forvejen eller mislykkes. Til sidst linker det til det, det oprettede, og viser under årsagen hver vært, det ikke importerede, og hver enhed, det importerede uden dens monitor. Et nyt forsøg prøver kun de mislykkede værter igen og opretter aldrig noget to gange. **Stop importen** stopper efter den vært, der importeres nu, og beholder det, der blev oprettet.

Importen kører på serveren og handler på dine vegne: hver enhed og hver monitor oprettes med dine tilladelser, og det, du ikke må oprette, vises med årsagen. Du kan lukke dialogen når som helst: scanningens række viser, hvor langt importen er nået, og **Se forløb** åbner den igen. **Importér flere enheder** starter forfra med de værter, der er tilbage. Én import tager op til 5.000 værter; importér en større scanning i dele, efter subnet eller efter, hvad værterne svarede på. Et projekts importer kører én ad gangen: en, der bestilles, mens en anden kører, venter på den.

### Kør en scanning igen

En scanning er ikke brugt op efter sin første kørsel. For at scanne det samme område igen, for eksempel efter at nye enheder er installeret, skal du klikke på **Kør igen** i scanningens række, under hvornår den sidst kørte. Den samme scanning kører igen med sit eget mål, sin sonde, sin scanningsmetode og sine loginoplysninger, så der oprettes ingen anden scanning: dens række viser **I kø**, derefter **Scanner**, og den nye kørsels resultater erstatter de tidligere, efterhånden som de kommer. Enheder, du allerede har importeret, forbliver, som de er. En scanning, der ikke gentages, viser **Efter behov** på listen og kører, hver gang du klikker på **Kør igen**.

**Kør igen** vises, så snart en kørsel er slut, fuldført eller mislykket: så længe en scanning står i kø eller kører, står dens fremskridt i stedet for knappen, og en ekstra kørsel afvises. En kørsel afvises også, så længe scanningens sonde ikke er forbundet til OneUptime, så scanningen beholder sine seneste resultater; start sonden, eller vælg en anden sonde under **Rediger**. En scanning, der gentages, beholder sin tidsplan: den gentages lige så ofte som før, og dens næste kørsel regnes fra, når denne slutter. At køre en scanning kræver tilladelse til at redigere opdagelsesscanninger; dens række viser, hvem der sidst kørte den, og auditlogs registrerer hver kørsel som vedkommendes. En API-nøgle med den tilladelse kan også køre en scanning, med `POST /api/network-device-discovery-scan/<scan ID>/run`.

### Sådan navngives fundne enheder

En fundet vært navngives efter det første af disse, den har:

1. Dens SNMP-systemnavn (`sysName`), det navn, enheden rapporterer om sig selv. En pladsholder som `localhost`, eller en IP-adresse, tæller ikke.
2. Dens NetBIOS-navn, det computernavn, en Windows- eller Samba-vært rapporterer om sig selv, når scanningen har **Slå Windows-navne op (NetBIOS)** slået til. Det beholder værtens store og små bogstaver: `WB0024KDS03`.
3. Dens reverse DNS-navn, den PTR-post, som sonden slår op efter scanningen.
4. Dens IP-adresse.

Enhedens egne navne kommer først, fordi det er de navne, dens ejere bruger: en Windows-vært, der hedder `WB0024KDS03`, beholder det navn, også når dens reverse-zone kalder den `wb-0024-kds03.wbhq.com`. Reverse DNS-navnet bevares også: **Gennemgå resultater** viser det ved siden af adressen, og enheden beholder det som sit **DNS-navn**. NetBIOS afkorter et computernavn til 15 tegn, så et NetBIOS-navn, der er begyndelsen på et længere reverse DNS-navn (`WB-0024-KITCHEN` for `wb-0024-kitchen-display-03.wbhq.com`), viger for reverse DNS-navnet.

**Gennemgå resultater** viser det navn, en enhed vil få, og den får det samme navn, uanset om du importerer den dér, eller en [auto-importregel](#importér-automatisk-med-auto-importregler) gør det. Enhedens værtsnavn er altid dens IP-adresse. Så længe en enheds navn stadig er det, discovery gav den, viser dens oversigt, hvor navnet kom fra, som **Navnekilde**.

**Navngiv enheder efter deres korte værtsnavn** afkorter et fuldt kvalificeret navn til dets første label: `core-sw-01.corp.example.com` importeres som `core-sw-01`. Det gælder et reverse DNS-navn og et `sysName`, der er et fuldt kvalificeret værtsnavn; alt andet (`Core Switch`, `ubuntu-22.04`, en IP-adresse) forbliver, som det er. Det ændrer kun, hvad enheder hedder, så der kræves ingen ny scanning: **Gennemgå resultater** og auto-importregler bruger det, næste gang de navngiver en vært, og enheder, der allerede er importeret, beholder deres navne.

En enhed, der er importeret fra en vært med et reverse DNS-navn, beholder det fulde navn som sit **DNS-navn**, uanset om scanningen bruger korte navne. Det vises på enhedens oversigt, søgningen på listen **Enheder** finder det, og lokationstildelingsregler matcher værtsnavnsmønstre mod det, så en regel `*.store-0660.corp.example.com` bliver ved med at placere en enhed, hvis navn har mistet sit domæne. Et NetBIOS-navn gemmes aldrig som DNS Name: værten rapporterer det om sig selv, og det er ikke en DNS-post.

> [!WARNING]
> Etiket- og ejerregler matcher på enhedens navn. Et mønster, der er skrevet til DNS-navne (`*.wbhq.com`) eller fulde navne (`*.corp.example.com`), matcher ikke en enhed, der er navngivet efter sit eget navn eller sit korte navn. Lokationstildelingsregler prøver også DNS Name, så de bliver ved med at matche.

For at afkorte enheder, du allerede har importeret, markerer du dem på listen **Enheder** og bruger **Shorten Names to Hostname**. Bekræftelsen viser, hvor mange enheder der omdøbes, med eksempler. En enhed uden DNS Name beholder sit fulde navn som DNS Name, medmindre det navn også er dens SNMP-systemnavn eller er langt nok til at være blevet afkortet ved import. En enhed springes over, når en anden enhed allerede har dens korte navn, når to markerede enheder ville få det samme korte navn, eller når dens navn er ændret, efter du markerede den. Lokationstildelingsregler kører igen for hver omdøbt enhed; etiket- og ejerregler gør ikke, så brug [Run Now](/docs/configuration/run-rules-now) på en regel, der matcher enhedsnavne. Eksisterende Ping-monitorer beholder deres navne, og metrikserier mærket med enhedsnavnet starter en ny serie under det nye navn.

:::details NetBIOS-navne: sådan virker opslaget
Windows- og Samba-værter har ofte ingen SNMP-agent, så uden dette vises de med et reverse DNS-navn, som deres ejere måske ikke bruger, eller med deres adresse. Med **Slå Windows-navne op (NetBIOS)** slået til spørger sonden efter scanningen hver vært uden SNMP-systemnavn om dens NetBIOS-navn med en NBSTAT-forespørgsel til UDP 137, værter uden reverse DNS-navn først. Indstillingen er slået til for nye scanninger og slået fra for scanninger, der blev oprettet, før den fandtes; at slå den til eller fra beholder scanningens resultater og træder i kraft, næste gang scanningen kører. Den er bedst mulig:

- Kun værter på private adresser (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`) og carrier-grade NAT-adresser (`100.64.0.0/10`) spørges. Offentlige adresser aldrig.
- Globale sonder sender aldrig forespørgslerne, uanset hvad scanningen siger. Kør scanningen fra en [brugerdefineret sonde](/docs/probe/custom-probe) inde i netværket, og tillad UDP 137 fra sonden og svarene tilbage.
- Navnet beholder værtens store og små bogstaver (`FILESRV01`) og bruges kun, når det er 1 til 15 tegn, en gyldig værtsnavnslabel og indeholder et bogstav.
- Opslaget spørger højst 2.000 værter pr. scanning og lægger op til cirka et minut til slutningen af scanningen. En brugerdefineret sonde kan hæve antallet af værter med `PROBE_DISCOVERY_NETBIOS_MAX_HOSTS`. Når grænsen eller tidsgrænsen stopper det før tid, siger scanningens statusmeddelelse, hvor mange værter der ikke blev spurgt, og en vært, der ikke svarer, beholder sit reverse DNS-navn, eller sin adresse, som navn.
- NBSTAT-forespørgsler til mange værter kan udløse regler for indtrængningsdetektion. Slå indstillingen fra på scanninger af netværk, hvor det betyder noget, eller sig det til dit sikkerhedsteam først.
:::

:::details Når en vært ikke har noget navn
En vært, der vises med sin adresse i **Gennemgå resultater**, viser **Intet navn fundet** og et (i) ved siden af. Hold musen over (i), eller giv det fokus, for at se, hvad hver måde at navngive den på gav:

- SNMP: scanningen tjekkede ikke SNMP, værten svarede ikke, eller den svarede uden systemnavn eller med et, der ikke kan være et navn, såsom `localhost` eller en IP-adresse.
- NetBIOS: indstillingen er slået fra for scanningen, scanningen kørte på en global sonde, adressen blev ikke spurgt (en offentlig adresse, eller værts- eller tidsgrænsen blev nået), eller værten svarede ikke på UDP 137.
- Reverse DNS: sondens DNS-server har ingen PTR-post for adressen, returnerede en, der ikke er et gyldigt værtsnavn, svarede ikke i tide, fejlede (SERVFAIL), afviste forespørgslen eller kunne ikke nås; eller adressen blev aldrig slået op, fordi scanningen løb tør for tid til navneopslag, eller DNS-serveren slet ikke svarede.

Sonden slår navne op gennem sine egne DNS-servere, dem i `/etc/resolv.conf`, hvor den kører: værtens for de medfølgende Docker Compose-sonder, klyngens DNS for en sonde i Kubernetes. Det er måske ikke de servere, din arbejdsstation spørger, så når en vært, du ved har en PTR-post, ikke viser nogen, så kør `oneuptime lookup <address>` [inde i sondens container eller pod](/docs/probe/custom-probe#test-indefra-sonden) for at se, hvad hver af dens DNS-servere svarer. Et opslag, der får timeout eller fejler, prøves igen én gang, så længe scanningens tid til navneopslag rækker, hvor hver konfigureret navneserver spørges på skift (op til tre), og kun den første navneservers "ingen PTR-post" er endeligt. Når opslag bliver ved med at fejle, siger scanningens statusmeddelelse, for hvor mange værter, og en ny scanning prøver igen. Navne i sondens `/etc/hosts` bruges, før DNS spørges.
:::

:::details Bedre navne fundet senere
En scanning finder ikke altid en værts bedste navn første gang. De delresultater, en kørende scanning uploader, har ingen navne, fordi reverse DNS- og NetBIOS-navne slås op én gang, efter scanningen, så en vært, der importeres fra dem — af en auto-importregel, eller fra **Gennemgå resultater**, mens scanningen stadig kører — navngives først efter sin IP-adresse. Et NetBIOS-svar kan gå tabt, og en vært kan få en SNMP-agent, efter den er importeret.

Derfor husker en enhed, som discovery navngav, hvor dens navn kom fra. Når en færdig scanning af dens adresse finder et bedre navn — dens SNMP-systemnavn eller NetBIOS-navn i stedet for dens reverse DNS-navn, et hvilket som helst navn i stedet for dens IP-adresse —, omdøbes enheden til det navn, en import ville give den nu, og dens DNS Name udfyldes, hvis den ikke har et. Hvis en anden enhed allerede har det navn, navngives enheden med sin adresse i parentes (`FILESRV01 (10.0.0.5)`), og hvis det også er optaget, beholder den sit navn. En scanning ændrer kun den enhed, som dens sonde kender på adressen, altså den, der får en vært til at vise **Allerede tilføjet**: en enhed på en anden lokation med samme adresse beholder sit navn og sine oplysninger, og når sonden ikke kan sige, hvilken af flere enheder den fandt, ændres ingen af dem.

Et navn bliver kun bedre: en enhed beholder sit navn, når dens DNS-post ændres, eller når en senere scanning ikke får noget NetBIOS-svar. En enhed med et DNS-navn omdøbes kun af en scanning, der finder det samme DNS-navn på dens adresse, så når adressen nu tilhører en anden maskine (et DHCP-lease, der er flyttet, for eksempel), overtager enheden ikke den maskines navn. En enhed, du har omdøbt — på dens side Indstillinger, via API'et eller med **Shorten Names to Hostname** — omdøbes aldrig af en scanning, og det samme gælder en enhed, som en [navngivningsregel](#navngiv-enheder-efter-din-navngivningskonvention) har navngivet. Enheder, der blev importeret, før discovery registrerede, hvor navne kom fra, beholder deres navne, bortset fra en, som en stadig kørende scanning importerede med dens IP-adresse; den omdøbes, når scanningen er færdig.
:::

### Navngiv enheder efter din navngivningskonvention

Når dine enheder følger en navngivningskonvention, du selv har fastlagt — `UN1216MNUPLR01` er menuafspilleren i afdeling 1216 —, skriver du den ned som **navngivningsregler** under **Netværk → Regler → Navngivningsregler**, og så navngiver discovery enhederne efter den i stedet for efter det, den finder. En regel siger, hvilke enheder (et IP-område, det fundne navn, MAC-adressen, producenten og lokationen, med de samme betingelser som i alle netværksregler) og hvad de hedder: et **navnemønster**, tekst, hvor de dele, der varierer fra enhed til enhed, står i krøllede parenteser.

| Pladsholder | Erstattes af | Eksempel |
| --- | --- | --- |
| `{site.code}` | **Lokationskode** for enhedens lokation (angiv den i lokationens indstillinger) | `1216` |
| `{site}` | Navnet på enhedens lokation | `Unit 1216` |
| `{discoveredName}` | Det navn, discovery fandt, som beskrevet ovenfor | `dmb-5` |
| `{ip}`, `{ip.1}` … `{ip.4}` | IP-adressen eller en af dens fire dele | `51` |
| `{mac}` | MAC-adressen, 12 cifre og bogstaver | `00050BB07FFC` |
| `{vendor}` | Hvem der har fremstillet enheden | `SICOM Systems` |
| `{lookup}` | Den værdi, reglens opslagstabel giver enheden | `MNUPLR01` |
| `{n}`, `{nn}`, `{nnn}` | Det laveste tal, der gør navnet unikt: `1`, `01`, `001` | `01` |

En pladsholder kan efterfølges af filtre, det ene efter det andet: `upper`, `lower`, `first:N`, `last:N`, `digits` og `nospaces`. `{vendor|first:3|upper}` er `SIC`, og `{site|digits}` er `1216` for en lokation, der hedder "Unit 1216". Regelformularen tilbyder hver pladsholder som en knap og navngiver en eksempelenhed, mens du skriver.

Nogle konventioner er en tabel snarere end en formel: i hver afdelings subnet er enheden på `.51` menuafspilleren `MNUPLR01` og den på `.151` den venstre skærm `MNUSCR01`. Åbn **Opslagstabel** i reglens trin **Navn**, vælg, hvad tabellen slår op efter — den sidste del af IP-adressen, IP-adressen, MAC-adressen eller det fundne navn — og skriv rækkerne, indsæt to kolonner fra et regneark, eller importér en CSV-fil (**Eksportér CSV** gemmer den som fil igen). Så navngiver `UN{site.code}{lookup}` alle afdelingers menutavler med én regel.

Reglerne prøves fra toppen af listen, og du trækker i dem for at ændre rækkefølgen. Den første aktiverede regel, der matcher en enhed og har alle de værdier, dens mønster skal bruge, navngiver den. En enhed, som en regel ikke kan navngive — dens lokation har ingen kode, dens adresse har ingen række i opslagstabellen — overlades til den næste regel. Enhedsnavne er unikke i et projekt, så et mønster med et tal tager det laveste tal, der stadig er ledigt — `UN{site.code}DRTPLR{nn}` tæller fra `01` i hver afdeling — og et mønster uden tal, hvis navn en anden enhed allerede har, lader enheden beholde sit fundne navn.

Regler navngiver en enhed, når den importeres: fra **Gennemgå resultater**, fra **Opdagede enheder** med **Føj til overvågning** og af auto-importregler. **Gennemgå resultater** viser under hver vært det navn, enheden bliver oprettet med — **Får navnet** `UN1216DRTPLR02` — eller hvorfor en regel ikke kan navngive den, og **Føj til overvågning** viser navnene på samme måde. En enhed, som en regel navngiver, beholder det navn, discovery fandt, som sit **Fundet navn** og oprettes i den lokation, lokationstildelingsreglerne giver den, så dens navn og dens lokation altid stemmer overens. En senere scanning omdøber den aldrig, heller ikke når den finder et bedre navn. En enhed, der stadig har det navn, discovery gav den, f.eks. en, der blev importeret under sin IP-adresse, mens dens scanning stadig kørte, navngives af reglerne, når en færdig scanning finder et bedre navn til den.

For at bringe de enheder, du allerede har, i overensstemmelse med reglerne, trykker du på **Anvend på eksisterende enheder** på siden Navngivningsregler eller markerer enheder på listen **Enheder** og bruger **Anvend navngivningsregler**. Intet omdøbes, før du bekræfter: forhåndsvisningen viser hver enhed, hvis navn ikke følger reglerne, med det navn, den ville få, og de enheder, en regel endnu ikke kan navngive, med årsagen, og tæller de enheder, der allerede følger dem. Enheder, som discovery eller en regel har navngivet, er afkrydset; enheder, hvis navne nogen har skrevet, vises uden kryds, så et navn, en person har valgt, kun ændres, når du sætter kryds ved det. En enhed, der allerede har et tal fra sit mønster, beholder det tal. At anvende reglerne kræver ret til at redigere navngivningsreglerne og til at redigere alle netværksenheder i projektet.

### Importér automatisk med auto-importregler

At gennemgå hver scanning i hånden skalerer ikke ud over de første par subnet. **Netværk → Regler → Regler for automatisk import** er der, hvor du skriver importen ned én gang: en regel siger, hvilke fundne værter den gør krav på (et IP-område og valgfrie mønstre for systemnavn, beskrivelse og `sysObjectID`), og eventuelt hvilken monitorskabelon og hvilken [OID Collection Template](#skabeloner-til-oid-indsamling) de enheder, den importerer, får. Monitoren fra en netværksenhedsskabelon læser hver enheds forespørgsler, monitoren fra en Ping-, IP-, Port- eller NTP-skabelon tjekker hver enheds egen adresse, og monitoren fra en Websted-, API- eller SSL-certifikatskabelon tjekker skabelonens URL med hver enheds adresse som vært. En enhed, som projektet allerede har, får også skabelonens monitor, medmindre den allerede har en: en monitor fra den samme skabelon eller af samme type, der tjekker det samme, og som er oprettet til den, tildelt den, bundet til den eller overvåger den. En monitor af en anden type eller en netværksenheds-monitor fra en anden skabelon eller uden skabelon forhindrer det aldrig, så en enhed får aldrig den samme monitor to gange og går aldrig glip af den, reglen giver. En monitor, som reglen har oprettet, tæller stadig med, efter at nogen har flyttet den til en anden skabelon eller frakoblet den, så reglen opretter den aldrig igen. En regel, der er markeret som undtagelse, gør ikke krav på noget og nedlægger veto mod de andre: sådan skæres printere og telefoner ud af en bred subnetregel.

Peger du en regel på en anden skabelon af samme slags, tilbyder formularen først at flytte dens enheders monitorer derhen, og det er det anbefalede valg. Reglens øvrige ændringer gemmes med det samme, monitorerne flyttes på serveren, og hver beholder sit navn, sin historik, sine etiketter, ejere og hændelser, og reglen bruger den nye skabelon, når hver eneste af dem er på den, så den aldrig giver en enhed en ekstra monitor. Siden viser flytningens fremskridt, med **Stands** og **Prøv igen**. **Gem uden at flytte** peger reglen på den nye skabelon med det samme og lader monitorerne være, som de er: hver enhed beholder sin monitor og får den nye skabelons ved siden af.

I en regel bestemmer **Tjek hvert**, hvor ofte scanningens sonde poller hver enhed, reglen importerer, ligesom **Tjek hvert**, når du importerer fra **Gennemgå resultater**; tomt er det hvert 5. minut. En regel med **Medtag værter kun med ping** slået til importerer også værter, der kun svarede på ping, herunder hver vært en [ICMP-scanning](#icmp-scanninger) finder, og giver også dem sin monitorskabelon: sonden pinger dem, så skabelonens kontroller af, om en enhed er oppe, og af de traps, den sender, virker for dem med det samme, og dens kontroller, der læser et SNMP-walk, så snart enheden har loginoplysninger.

Regler har ingen egen tidsplan og behøver ingen. Aktiverede regler kører af sig selv mod hver scannings resultater, efterhånden som de kommer, inklusive de delresultater, en lang scanning uploader, mens den stadig kører, så værter importeres inden for et minut efter at være fundet i stedet for ved slutningen af området. Slå **Gentag denne scanning** til på en discovery-scanning, og parret bliver en stående ordning: scanningen scanner sit område igen med dit interval, og hver ny vært, den finder, importeres, uden at nogen trykker på noget.

At gemme en regel anvender den også på resultater, projektet allerede har: en regel, du skriver eller aktiverer i dag, når værter fundet inden for de seneste 24 timer inden for cirka et minut, så en regel, der skrives efter en scanning, ikke bliver stående og venter på, at scanningen kører igen. Ældre resultater lades være, fordi det at importere et miljø, der blev fundet i sidste måned, er en beslutning, ikke en bivirkning af at gemme en regel. For at importere det, et område indeholder i dag, skal du klikke på **Kør igen** på dets scanning: de nye resultater er friske, og reglerne importerer dem inden for et minut, efter at de er kommet. For at importere de gamle resultater, som de er, skal du bruge reglens to knapper, der når hver scanning i projektet, uanset hvor gammel:

- **Prøvekørsel** vurderer hver færdig scanning og rapporterer, hvad reglen ville importere og overvåge. Intet skrives, så det er den sikre måde at se, hvad en regel ville gøre krav på, før du aktiverer den på et miljø i drift. En deaktiveret regel kan prøvekøres; kun en rigtig kørsel kræver, at den er aktiveret, og derfor starter en regel, der oprettes i dashboardet, med **Aktiveret** slået fra: lav en prøvekørsel, og slå den så til.
- **Kør regel** udfører den samme vurdering og gennemfører importen.

**Hvem må køre en regel.** En kørsel når hver scanning i projektet, så det at trykke på **Prøvekørsel** eller **Kør regel** kræver rettigheder, der når hele projektet: ret til at redigere reglen, til at oprette netværksenheder og - når reglen har en monitorskabelon - til at oprette monitorer, hver med omfang over alle ressourcer i projektet. En rettighed, der er begrænset til etiketter eller til ejede enheder, er ikke nok, og et teams blokering med etiketter på oprettelse af enheder eller monitorer afviser kørslen. **Kør nu** på en lokationstildelingsregel eller en regel for enhedsetiketter kræver ret til at redigere reglen og til at redigere netværksenheder, med omfang over hele projektet på samme måde (se [Kør regler på eksisterende ressourcer](/docs/configuration/run-rules-now#før-du-begynder), som nævner hver rettighed).

Store miljøer importeres i afmålte batches. At oprette en enhed eller en monitor kører hele pipelinen — lokationstildeling, ejere, etiketter og, for monitorer, abonnementet, statussen og arbejdet med statussider —, så en kørsel opretter nogle hundrede af hver ad gangen i stedet for titusinder på én gang. Ét tryk på **Kør regel** driver så mange batches, som miljøet kræver, og rapporterer det samlede antal, så en scanning af 900 routere er ét tryk. Hvis en kørsel stopper med arbejde tilbage, siger rapporten præcis hvor meget ("Stopped at the run cap with 409 active monitors still to create"), og et nyt tryk på knappen fortsætter: værter, der allerede er importeret, og monitorer, der allerede er oprettet, springes over, så en ny kørsel aldrig tilføjer to gange.

Enheder og monitorer er adskilt arbejde med adskilte grænser: en regel, der får en monitorskabelon, efter dens enheder er importeret, opretter slet ingen enheder, kun monitorer, og dens rapport siger det.

### ICMP-scanninger

Med **ICMP (ping)** som **Scanningsmetode**, som en ny scanning starter på, er en scanning en almindelig ICMP-scanning: den pinger hver adresse i området, rapporterer dem, der svarede, og sender slet ingen SNMP-pakker. Formularen har intet trin til SNMP-loginoplysninger, så den er én side med **Start scanning** på, og der spørges ikke om, og gemmes ikke, nogen version, community string eller v3-loginoplysning på scanningen.

Du kan ændre metoden senere, under scanningens **Rediger**. En ændret metode kører scanningen igen: de værter, dens seneste kørsel fandt, ryddes, og enheder, du allerede har importeret, forbliver, som de er.

Grib til en, når:

- Du ingen SNMP-loginoplysninger har til området: et laboratorium, en lejers netværk, et subnet, du har arvet. En ICMP-scanning fortæller dig, hvad der er i live dér, uden at du først skal gætte en community string.
- Du vil have en inventarscanning snarere end et identitetstjek: hvad der svarer i dette område, ikke hvilken model det er. Den er også den hurtigste af de to, fordi den springer SNMP-forespørgslen og dens timeout pr. vært over på værter, der svarer på ping, men ikke vil tale SNMP med dig.

To ting, du skal vide, før du kører en:

- Sonden har brug for et runtime-miljø, der tillader ICMP. Scanningen pinger med `fping`, én proces til tusindvis af adresser, og giver hver adresse de to ekkoer med et sekunds mellemrum, som `ping` ville give den. Når `fping` mangler eller fejler, kører den i stedet operativsystemets `ping` én gang pr. adresse, hvilket koster sonden mere CPU. Begge har brug for kapabiliteten `NET_RAW` eller et `net.ipv4.ping_group_range`, der omfatter sondens bruger (`fping` fra version 5.2). OneUptimes egne udrulninger har det ene eller det andet: `docker-compose.base.yml` tilføjer kapabiliteten, Helm-chartet sætter området, og sondens image har begge programmer. En fejl her betyder som regel, at en hærdet Kubernetes-`securityContext` forhindrer sonden i at pinge, eller at et brugerdefineret sonde-image har udeladt både `fping` og `ping`. En ICMP-scanning har så intet andet at prøve, så den fejler med en besked, der siger det, i stedet for at rapportere et tomt område. Hvis ping holder op med at virke undervejs, beholder scanningen de værter, den allerede har bekræftet, og siger, at området ikke blev fuldt tjekket.
- Alt, den finder, importeres som en sonde-pollet enhed uden loginoplysninger, som scanningens sonde pinger fra dens første polling. Tilføj loginoplysninger, på enheden eller som en profil på den eller dens lokation, når du har dem, og sonden begynder også at walke enheden.

En ICMP-scanning finder kun værter, der svarer på ICMP-ekko. Værter, der smider ping væk (Windows-værter som standard og ofte administrations-VLAN'er), forbliver usynlige for den, også når de svarer på SNMP. En SNMP-scanning dækker det tilfælde: når dens ping-runde slet ikke finder nogen, der svarer på SNMP, går den tilbage og spørger også de tavse adresser via SNMP. Så hvis du forventer administrerede enheder i et område, og en ICMP-scanning kommer tom tilbage, så skift dens **Scanningsmetode** til **SNMP**.

## Advarsler

Polling giver dig status, inventar og grafer. Hændelser, advarsler og tilkald kræver en monitor, og der er to måder at få en på: en advarselspolitik, der holder en monitor på hver enhed i et sæt, eller en monitor, du opretter til én enhed.

### Advarselspolitikker

**Netværk → Indstillinger → Advarselspolitikker** er der, hvor en flådes advarsler skrives ned én gang. En politik siger, hvilke enheder (et omfang af lokationer, enhedsroller og etiketter) og hvad de advarer om (en monitorskabelon til netværksenheder), så "hver lagerswitch opretter en hændelse, når den bliver utilgængelig" er én række i stedet for to hundrede monitorer.

```mermaid title="Hvad en advarselspolitik vedligeholder"
flowchart TB
    Scope["Omfang: lokationer, roller<br/>og etiketter"]
    Template["Monitorskabelon til<br/>netværksenheder"]
    Match["Hver sonde-pollet enhed,<br/>der matcher omfanget"]
    Monitors["Én monitor pr. enhed,<br/>opkaldt efter den"]
    Alerts["Hændelser og advarsler"]
    Scope --> Match
    Match --> Monitors
    Template --> Monitors
    Monitors -->|"Kriterie opfyldt"| Alerts
```

OneUptime holder derefter én netværksenheds-monitor pr. matchende enhed, lavet ud fra skabelonen, efterhånden som enheder tilføjes, flyttes mellem lokationer, får nye etiketter, arkiveres og fjernes; switch nummer to hundrede og et er dækket i det øjeblik, den findes. En ændring af nogle få enheder anvendes med det samme, og en runde hvert femte minut henter større ændringer ind, som at flytte tusind enheder ind i en lokation.

- **Omfang** er OG på tværs af typer og ELLER inden for en type: en enhed skal matche lokationerne og rollerne og etiketterne, hvor "i lokation A eller lokation B" opfyldes af hver af dem. En tom type matcher alt, så en politik med hver type tom dækker hver enhed i projektet, og tabellen viser **Alle enheder** ved den.
- Kun sonde-pollede enheder, der har en sonde, er dækket. En enhed med tilsidesættelsen med bundet monitor har allerede sin egen monitor, og en arkiveret enhed lades være.
- Oprettede monitorer opkaldes efter enheden og holdes i takt med skabelonen: rediger skabelonens kriterier, og hver monitor følger med; rediger en oprettet monitor i hånden, og den næste synkronisering overskriver den. At deaktivere en politik sætter dens monitorer i bero uden at slette dem; at slette en politik sletter de monitorer, den har oprettet.
- Det, nogen slår til eller fra i hånden, bliver sådan. En oprettet monitor, som nogen har slået fra, forbliver slået fra, indtil nogen slår den til igen, uanset hvad der ændres i politikken eller på enheden: når en deaktiveret politik aktiveres igen, slås kun de monitorer til, som deaktiveringen slog fra. En monitor, som nogen slår til, mens politikken er deaktiveret, kører videre.
- Hvis nogen flytter en oprettet monitor til en anden skabelon eller frakobler den fra politikkens skabelon, er den din fra da af: politikken slipper den, erstatter eller sletter den aldrig og giver dens enhed ingen anden monitor. Se [Monitorskabeloner](/docs/monitor/monitor-templates).
- Peger du en politik på en anden skabelon, flyttes dens monitorer derhen i stedet for at blive erstattet. Før den gemmer, siger formularen, hvor mange monitorer der flyttes: hver får den nye skabelons kriterier, interval og sondeenighed, beholder sit navn, sin historik, sine etiketter, ejere og hændelser og hører stadig til politikken. Flytningen kører på serveren med fremskridtet på siden, og en monitor, som nogen har flyttet eller frakoblet i mellemtiden, forbliver, som de valgte.
- En skabelon kan kun bære én politik og kan ikke samtidig vælges af en auto-importregel, fordi en oprettet monitor tilhører én enhed og én skabelon. Formularen afviser de valg med en sætning. En politik overlever sin skabelon: den beholder sit navn og omfang, opretter intet, før en anden skabelon vælges, og vises uden skabelon i tabellen.

> [!IMPORTANT]
> Hver monitor, en politik opretter, tæller med i dit abonnement. En politik over et stort miljø er mange monitorer fra én gemning, så bekræftelsen af den anbefalede politik nævner projektets antal enheder, før den opretter noget.

Tabellens kolonne **Covered Devices** viser **Endnu ikke talt** indtil politikkens første synkronisering, og **Seneste synkronisering** siger, hvornår det var, eller hvorfor den fejlede.

Uden politikker endnu tilbyder siden **Create the recommended policy**: en monitorskabelon **Network device alert pack (recommended)**, der bærer den [anbefalede advarselspakke](#anbefalet-advarselspakke), og en politik **Alert on every device**, der anvender den på hele projektet. Skabelonen findes igen ved en markør i dens beskrivelse, så handlingen aldrig opretter en ekstra kopi, og den er en monitorskabelon, du også kan bruge til monitorer, du selv opretter. Indsnævr politikkens omfang bagefter, hvis hele projektet er for meget.

### Én enhed ad gangen

Åbn enhedens side, og klik på **Opret monitor** på kortet **Monitors alerting on this device**. Monitorformularen åbner med typen Netværksenhed og enheden valgt og den [anbefalede advarselspakke](#anbefalet-advarselspakke) udfyldt: gennemgå den, sæt alvorsgrader og vagtpolitikker, og gem.

De fleste switche, routere, firewalls og printere har også en webgrænseflade på deres egen adresse. **Overvåg webgrænseflade**, på samme kort, åbner en **Websted**-monitor for den: `https://` på enhedens adresse, med **Tillad selvsignerede certifikater** slået til, da en enheds webgrænseflade næsten altid har et, kontrolleret fra enhedens egen sonde og opkaldt efter enheden. Ret URL'en, hvis grænsefladen svarer på `http`, på en anden port eller under en sti, og gem så. Kortet viser monitoren, så længe dens navn indeholder enhedens navn, og dens URL er på enhedens adresse; den ændrer ikke enhedens status.

For at oprette en fra **Monitorer** i stedet:

1. Gå til **Monitorer**, og klik på **Opret monitor**.
2. Vælg **Netværksenhed** som monitortype.
3. Vælg den netværksenhed, der skal advares om. Alt om indsamling af data — værtsnavn, loginoplysninger, tidsplan, interface-walks, tilstands-OID'er — kommer fra enheden; monitoren vælger kun, hvad der skal advares om, gennem sine kriterier.

En netværksenheds-monitor har intet eget interval: den vurderes, hver gang enhedens pollingresultater ankommer, og hver gang en trap fra enheden ankommer.

Når pollingen stopper, vurderes monitoren stadig. Når en enhed har været tre pollingintervaller, og mindst ti minutter, uden polling, vurderes dens monitorer én gang, hver gang pollingen stopper, som en polling, der ikke kunne nå den (et tjek kører hvert femte minut): et kriterium, der matcher, at **SNMP-enhed er online** eller **Enhed er tilgængelig (ICMP)** er False, for eksempel **Device unreachable**, udløses, og hændelsen siger, hvorfor der ikke kom nogen polling, for eksempel at sonden er nede, eller at enheden ingen sonde har. En enhed med polling slået fra eller med [tilsidesættelsen med bundet monitor](#tilsidesættelsen-med-bundet-monitor) lades i fred. Den næste polling vurderer monitoren som normalt. En sonde, der er bagud, er dog ikke en enhed, der er nede: den poller de enheder, der har ventet længst, først, og resten venter på deres tur, så mens en enheds sonde er forbundet og bagud, kan enheden gå så meget længere uden polling, som sonden er bagud, plus fem minutter. Med sin sonde 20 minutter bagud har en enhed, der polles hvert 5. minut, 40 minutter. Indtil da beholder dens monitorer status fra deres seneste polling og tilkalder ingen, og den polling, der når enheden, vurderer dem, så en enhed, der er nede, åbner sin hændelse først da. En enhed, der går længere uden polling, end sondens efterslæb forklarer, vurderes som utilgængelig, og hændelsen siger, at efterslæbet ikke forklarer ventetiden. Første gang en sonde holder sine enheders monitorer tilbage, mens den er bagud, får dens ejere, eller Projektejere, hvis den ingen ejere har, besked én gang, som når den mister forbindelsen, med hvor langt bagud den er, og hvor mange af dens enheder der venter. Brug en sondestatusmonitor for at tilkalde nogen, hver gang en sonde kommer bagud. En sonde, der har mistet forbindelsen, er ikke bagud: dens enheder vurderes som utilgængelige efter tre pollingintervaller, som ovenfor.

En monitor, du opretter til en enhed, er tildelt den: en, du opretter fra kortet, og en, du opretter fra **Monitorer** på adressen for en enhed, som dens sonder kender, fundet som en scannings værter: en enhed, de poller, ellers den eneste med adressen på en lokation, hvor de poller enheder eller er standardsonde. Sonder, der ikke poller noget og ikke er standardsonde på nogen lokation, tildeler den kun til en enhed uden lokation, som er den eneste i projektet med adressen, så en monitor aldrig tildeles en enhed på en anden lokation på et gæt. I alle andre tilfælde vælger du enheden under **Netværksenhed** i formularens **Flere felter** eller ændrer den senere på monitorens kort **Detaljer**. **Tilføj eksisterende monitor** på enhedens kort tildeler den en monitor, du har oprettet før. En tildelt monitor vises på enhedens sider, det, den udløser, knyttes til enheden, og en import eller en regel for automatisk import tæller den med, så enheden aldrig får en anden monitor af samme type. **Fjern**, på rækken for en tildelt monitor, ophæver tildelingen, når du bekræfter: Den vises ikke længere på enheden, det, den udløser fra da af, knyttes ikke til enheden, og importer og regler for automatisk import holder op med at tælle den med. Selve monitoren bliver ved med at tjekke, uændret. En monitor, som enheden viser af en anden grund, for eksempel en monitor, som en import har oprettet til den, eller den monitor, enheden er bundet til, har ingen **Fjern**. Når en monitors sonder ændres, finder OneUptime dens tildeling igen på samme måde. En monitor, der ikke er tildelt nogen enhed, tildeles den enhed, dens sonder nu ser. En tildeling, OneUptime har lavet, flyttes til den enhed eller fjernes, når de ikke ser nogen eller ikke kan skelne to. En tildeling, du selv har lavet eller fjernet, bliver, som du efterlod den, og det samme gør en tildeling fra før OneUptime begyndte at registrere, hvem der lavede den. Hver ændring noteres i monitorens feed. Under enhedens egne monitorer viser dens kort de monitorer, der tjekker dens adresse, men ikke er tildelt nogen enhed. **Tilføj** tildeler en, hvis sonder ser denne enhed. En, hvis sonder ikke kan skelne den fra en anden enhed med adressen, eller som ikke poller nogen enhed og ikke er standardsonde på nogen lokation, siger hvorfor og nævner de andre enheder: Hvis den tjekker denne enhed, så tildel den med **Tilføj eksisterende monitor**.

### En enheds hændelser og advarsler

En hændelse eller en advarsel kan handle om en netværksenhed. Vælg enheden under **Andre berørte ressourcer**, når du erklærer en hændelse eller opretter en advarsel, eller lad en monitor tilknytte den: det, en monitor udløser, knyttes til den enhed, den rapporterer om — den enhed, en netværksenheds-monitor overvåger, den enhed, monitoren er bundet til, den enhed, en discovery-import oprettede monitoren til, og den enhed, en monitor, du selv har oprettet, er tildelt.

Enhedens sider **Hændelser** og **Advarsler**, under **Aktivitet** i dens menu, viser det, der er knyttet til den, og menuen og enhedens oversigt tæller de åbne. **Erklær hændelse** og **Opret advarsel** på de sider starter med enheden valgt.

### Standardværdier for brugerdefinerede felter

Hvis dit projekt definerer brugerdefinerede monitorfelter — producent, konfigurationselement, ansvarlig tjeneste, hvad end din CMDB har brug for —, kan en monitorskabelon udfylde dem. Åbn skabelonen fra **Monitorer → Indstillinger → Skabeloner**, og sæt dens **Standardværdier for brugerdefinerede felter**.

Hver monitor, der derefter laves ud fra den skabelon, får de værdier med: dem, du opretter med **Opret monitor fra skabelon**, og dem, som en auto-importregel eller en advarselspolitik opretter, når en [discovery-scanning](#find-enheder-med-en-netværksscanning) henter tusind enheder ind på én gang.

- Et felt, der står tomt på skabelonen, er ikke en standard: hver monitor bliver ved med at udfylde det selv, så en skabelon kan sætte producenten for en hel switchflåde, mens konfigurationselementet forbliver pr. enhed.
- Standarder gælder, når en monitor oprettes, ikke for monitorer, der allerede findes. **Synkroniser brugerdefinerede felter til tilknyttede monitorer**, på samme kort, skubber dem ud på de eksisterende monitorer. Den overskriver de felter, skabelonen sætter, inklusive værdier skrevet i hånden, og dens bekræftelse nævner de felter først; felter, som skabelonen lader stå tomme, røres aldrig.

En almindelig **Synkronisér fra skabelon** lader brugerdefinerede felter være: at skubbe kriterier eller et interval ud omskriver aldrig værdierne på dine monitorer.

## Overvågningskriterier

Kriterier tjekker hvert pollingresultat og hver trap og opretter hændelser eller advarsler.

### Tilgængelige filtertyper

| Filtertype | Hvad den tjekker | Ved en polling kun med ping |
| --- | --- | --- |
| SNMP Device Is Online | Om enheden kan nås, via ping eller SNMP: samme afgørelse som dens status. Trods navnet er en enhed, der svarer på ping, online, mens dens SNMP fejler. | Vurderes |
| Device Is Reachable (ICMP) | Om enheden svarede på sin sondes ping ved denne polling, uanset hvad SNMP gjorde. | Vurderes |
| ICMP Response Time (in ms) | Den gennemsnitlige rundtur for pollingens ping. Ingen afgørelse ved en polling, hvis ping ikke fik noget ekko tilbage. | Vurderes |
| ICMP Packet Loss (in %) | Andelen af pingets ekkoer, som enheden ikke besvarede. | Vurderes |
| SNMP Walk Is Succeeding | Om det seneste SNMP-walk lykkedes. Falsk er tilstanden "SNMP failing": tilgængelig, men interfaces og inventar er holdt op med at blive opdateret. | Vurderes ikke |
| SNMP Response Time (in ms) | Walkets svartid i millisekunder, aldrig pingets. | Vurderes ikke |
| SNMP OID Value | Den værdi, én OID returnerede. | Vurderes ikke |
| SNMP OID Exists | Om en OID returnerer en værdi. | Vurderes ikke |
| SNMP OID Rate (per second) | Hvor hurtigt en tæller-OID er vokset pr. sekund siden den forrige polling: en tæller vokser kun, så advar på dette, ikke på dens værdi. Ingen vurdering, før den er læst to gange. | Vurderes ikke |
| SNMP Interface Is Down | Sand, når et administrativt aktiveret interface er driftsmæssigt nede, eller når enheden ikke længere viser det interface, som kriteriet nævner. | Vurderes ikke |
| SNMP Interface Utilization (in %) | Linkudnyttelsen på det travleste interface. | Vurderes ikke |
| SNMP Interface Errors (per second) | Fejlraten på det værste interface. | Vurderes ikke |
| SNMP Fibre Channel Counter (per second) | Én Fibre Channel-tæller for en SAN-switchs porte — CRC-fejl, kasserede rammer, kredittab og resten — pr. sekund, på den værste port i omfanget; `*` udløser én advarsel pr. port. | Vurderes ikke |
| SNMP Transceiver Not Detected | Sand, når en port, der havde et modul, ikke har rapporteret noget i to pollinger i træk, mens porten er aktiveret. | Vurderes ikke |
| SNMP Transceiver Past Alarm Threshold | Sand, når et moduls måling er ved eller forbi en alarmtærskel, som enheden rapporterer, eller enheden melder signaltab eller senderfejl. | Vurderes ikke |
| SNMP Transceiver Past Warning Threshold | Det samme ved advarselstærsklerne; et modul forbi en alarmtærskel tæller også. | Vurderes ikke |
| SNMP Transceiver RX Power Drop (in dB) | Hvor langt et moduls modtagne effekt ligger under dets bedste døgngennemsnit for de seneste 30 dage. | Vurderes ikke |
| SNMP Transceiver Reading | Én måling — RX- eller TX-effekt (dBm), temperatur (°C), forsyningsspænding (V) eller biasstrøm (mA) — mod en værdi, du selv sætter, til enheder, der ikke rapporterer tærskler. Opfyldt, når en lane på et modul inden for omfanget matcher. | Vurderes ikke |
| SNMP Table Value | Én kolonne i en [SNMP-tabel](#snmp-tabeller), række for række. Opfyldt, når en række inden for omfanget matcher; Row `*` giver én advarsel pr. række. | Vurderes ikke |
| SNMP Table Row Is Unhealthy | Sand, når en række inden for omfanget har en status uden for sin kolonnes sunde værdier. Row `*` giver én advarsel pr. række. | Vurderes ikke |
| SNMP Table Row Count | Hvor mange rækker en tabel, eller rækkerne inden for omfanget, har. | Vurderes ikke |
| SNMP Trap Received (Trap OID) | Opfyldt, når en trap med den angivne OID ankommer fra enheden. | Drevet af traps |
| SNMP Trap Varbind Value | De værdier, en trap bærer, eller én varbind i den. | Drevet af traps |

Ved en polling, hvor intet walk kørte, giver kriterierne markeret "Vurderes ikke" ingen afgørelse i stedet for en fejlende. Et kriterie, der opretter en hændelse, når SNMP-svartiden er for høj, kan ikke udløses på en enhed, der kun pinges, så en enhed kun med ping, der overvåges af walk-baserede kriterier, giver aldrig falsk alarm. En polling, der ikke kunne læse enhedens interfaces eller en tabel, eller som ikke fik svar over SNMP, giver heller ingen afgørelse om dem: En hændelse, der er åben for et af dem, forbliver åben, indtil en polling læser det igen.

ICMP-tjekkene læser det ping, som hver polling allerede sender fra enhedens sonde ved siden af dens SNMP-walk, så de kræver ingen Ping-monitor og ingen opdatering af sonden. De kan vurderes over et tidsrum, ligesom svartidstjekkene. En polling fra en sonde, der er for gammel til at pinge, giver ingen afgørelse på dem.

Interfacetjekkene kræver **Walk Interfaces** slået til i enhedens pollingindstillinger, som det er som standard. OID-tjekkene læser enhedens konfigurerede tilstands-OID'er. Administrativt deaktiverede interfaces er nede med vilje og tæller aldrig som fejl.

**SNMP-interfaceudnyttelse (i %)** tager også **Unormalt høj**, **Unormalt lav** og **Unormal**, med **Følsomhed** og **Baseline-vindue** som på en [Metrik-monitor](/docs/monitor/metrics-monitor). Hvert interface i omfanget sammenlignes med sin egen udnyttelse i samme time på ugen på tidligere dage, sådan som dette trin af monitoren har pollet den, så et backup-link, der kører fuldt hver nat, bedømmes efter sine egne nætter og ikke efter de stille porte ved siden af. Hændelsen eller advarslen nævner det interface, der ligger længst uden for sit interval, og hvor mange flere der ligger uden for deres. Et interface lærer stadig og udløser intet, indtil den time på ugen har to ugers historik for det.

Udnyttelse, der blev pollet, før hvert trin fik sin egen historik, hører ikke til noget trin. En monitor med ét trin læser den som sin egen og skal derfor ikke lære forfra; en monitor med flere trin udelader den, og hvert trin lærer af sine egne pollinger. Et interfaces historik rækker så langt tilbage, som monitormetrikker gemmes: 30 dage, medmindre en selvhostet installation ændrer det. Gemmes de i under to uger, sammenligner en monitor med ét trin hvert interface med intervallet for alle dens interfaces samlet, og en monitor med flere trin bliver ved med at lære.

Kriterier for SNMP-tabeller vælger en tabel, en kolonne (for SNMP Table Value) og et rækkeomfang. Tom vurderer hver række som én samlet advarsel; `*` giver en separat advarsel for hver række, der hver løses for sig og er opkaldt efter sin række; alt andet navngiver én række efter navn eller indeks. Tal sammenlignes som tal, og tekst sammenlignes både med den rå værdi og med dens etiket, så Ikke lig med `active` og Ikke lig med `1` begge fanger en Sophos-tunnel, der er nede. En tabel, hvis walk fejlede ved denne polling, vurderes ikke i stedet for at blive læst som tom, og tabelkriterier vurderer kun det aktuelle walk, ikke et tidsrum.

Transceiverkriterier har omfang som interfacetjekkene: tom vurderer hvert modul som én samlet advarsel, `*` giver en separat advarsel for hver port med et modul (hver løst for sig og opkaldt efter sin port), og alt andet navngiver én port efter navn eller alias. De vurderer enhedens [transceivere](#transceivere), som de er ved denne polling, der allerede bærer deres historik — hvor mange pollinger et modul har manglet, en måneds modtagne effekt —, så heller ikke de vurderes over et tidsrum. En polling, hvis læsning af transceivere fejlede, lader dem vurdere den seneste gode læsning, så en åben advarsel ikke løses ved en polling, der ikke kunne se.

### En ny monitors kriterier

En ny netværksenheds-monitor starter med tre kriterier. De tjekkes i rækkefølge, og det første, der matcher, sætter monitorens status:

| Kriterie | Matcher, når | Status | Udløser |
| --- | --- | --- | --- |
| Offline | Enheden svarer hverken på ping eller SNMP: **SNMP-enhed er online** er Falsk. | Offline | En hændelse |
| SNMP fejler | Enheden svarer på ping, **Enhed er tilgængelig (ICMP)** er Sand, mens dens walk fejler, **SNMP-walk lykkes** er Falsk. | Online | En advarsel med projektets advarselsalvor |
| Online | Enheden svarer på ping eller SNMP. | Online | Intet |

At SNMP fejler, betyder ikke, at enheden er offline. En ændret community string, en stoppet SNMP-agent eller en ACL stopper walket på hver enhed, den rammer, mens hver af dem stadig svarer på ping og videresender trafik. Ét problem med loginoplysninger på tværs af 3.000 switches giver 3.000 advarsler om, at SNMP fejler, med én ting at rette, i stedet for 3.000 enheder, der er nede på dine statussider. Advarslen løses ved den første polling, hvis walk lykkes.

Kriteriet "SNMP fejler" sætter selv status til Online, så en enhed, der var offline i en polling og kom tilbage med SNMP, der stadig fejlede, står som Online ved den polling, med advarslen.

Offline kræver, at begge fejler, ikke kun pinget, fordi udstyr bag en ACL, der blokerer ICMP fra sonden, stadig svarer på SNMP og er oppe. Hvis alle de enheder, du overvåger, svarer på ping, kan du i stedet lade dit Offline-kriterium være **Enhed er tilgængelig (ICMP)** er Falsk og tilføje kriterier med **ICMP-svartid (i ms)** eller **ICMP-pakketab (i %)** for et langsomt link eller et link med pakketab. For en enhed, der kun pinges, meldes det aldrig, at dens SNMP fejler: uden walk vurderes det kriterium ikke.

Monitorer, der er oprettet før dette, beholder de kriterier, de har. For at give en af dem de nye kriterier skal du tilføje dem på monitorens kriterieformular eller på den skabelon, dens monitorer er oprettet fra, og bruge **Synkronisér fra skabelon**.

### Anbefalet advarselspakke

Klik på **Add Recommended Alerts** på kriterieformularen for at tilføje et færdigt sæt kriterier: de advarsler, de fleste netværksoperatører vil have, uden at bygge dem i hånden hver gang. Pakken udfyldes, når du opretter en monitor fra enhedens side, og det er den, skabelonen i den anbefalede advarselspolitik bærer.

| Kriterie | Udløses når | Opretter |
| --- | --- | --- |
| Device unreachable | Enheden holder op med at svare på ping og SNMP. | Hændelse |
| SNMP walk failing | Enheden svarer på ping, men dens SNMP-walk fejler. Den holder monitoren online. | Advarsel |
| Interface down | Et administrativt aktiveret interface går driftsmæssigt ned. | Hændelse |
| Interface saturated | Et interface kører over 80 % udnyttelse. | Advarsel |
| Interface errors | Et interface registrerer mere end 1 fejl pr. sekund. | Advarsel |
| Transceiver not detected | Et modul registreres ikke længere i en port, der stadig er aktiveret, i to pollinger i træk. | Advarsel |
| Transceiver past its alarm threshold | Et moduls måling er forbi en alarmtærskel, som enheden rapporterer, eller enheden melder signaltab eller senderfejl. | Advarsel |
| Transceiver RX power dropping | Et modul modtager mindst 2 dB mindre lys end på sin bedste dag i de seneste 30. | Advarsel |

Når enheden walker [SNMP-tabeller](#snmp-tabeller), der erklærer sunde værdier, tilføjer pakken også ét kriterie **SNMP-tabelrække er usund** pr. sådan tabel, med Row `*`: en hændelse pr. række for tunneler, routingnaboer og en controllers access points ("IPsec Tunnels: row unhealthy", eller "Access Points: row unhealthy" for et access point, der er forsvundet fra sin controller), og en advarsel pr. række for hardwaretabeller og radioer.

SNMP walk failing er med vilje en advarsel og ikke en hændelse: enheden er ikke nede, så det ville være forkert at vække nogen klokken 2 om natten for det, men dens inventar er holdt op med at blive opdateret, og nogen bør rette loginoplysningerne. Den udløses aldrig på en enhed kun med ping, fordi kriteriet ikke vurderes, når der ikke kørte noget walk, og heller ikke på en enhed, der ikke svarer på noget, hvilket er **Device unreachable**: den tjekker også **Enhed er tilgængelig (ICMP)**.

Den sætter også monitorens status til online, når den matcher. Dens advarsel løses ved den første polling, hvis walk lykkes.

Pakkens andre advarsler ændrer ingen status, og et kriterium, der ikke ændrer nogen status, afgør ingen: status kommer fra de kriterier, der ændrer den, Device unreachable, Interface down og tabellernes hændelser, og når ingen af dem matcher, står monitoren på sin standardstatus, online. En enhed, der missede en polling og kom tilbage med en port over 80 %, en port, der logger fejl, et modul over sin tærskel eller en blæser, der er gået i stykker, er derfor online ved den polling, med advarslen åben. Tidligere forblev den offline, så længe nogen af de advarsler blev ved med at matche, med sin hændelse løst og sin statusside rød: kun det første kriterium, der matchede, afgjorde status. Monitorer, der tidligere er oprettet fra pakken, behøver ingen ændring for dette. For at holde **SNMP walk failing** stille på en enhed, der ikke svarer på noget, skal du tilføje **Enhed er tilgængelig (ICMP)** er Sand til det kriterium på en skabelon eller monitor, der tidligere er oprettet fra pakken, og derefter bruge **Synkronisér fra skabelon** på skabelonens monitorer; en advarselspolitiks monitorer følger selv dens skabelon.

Hvert af pakkens kriterier kontrollerer noget for sig, så hvert åbner sin egen advarsel eller hændelse, uanset hvad der ellers matcher ved samme polling: en port over 80 % og en port, der logger fejl, ved én polling er **Interface saturated** og **Interface errors**, to advarsler, der hver løses, når deres eget problem forsvinder. Et kriterium, du tilføjer, og som kontrollerer det samme som et af pakkens med en anden tærskel, f.eks. et kritisk niveau over 95 % for **Interface saturated**, er et niveau af det: enheden eller porten får én advarsel, fra det af de to, der kommer først på listen.

De tre transceiverkriterier giver én advarsel pr. port (`*`) og er advarsler i stedet for hændelser af samme grund: et mørkt modul tager allerede sit interface ned, og Interface down kalder ud for det, mens disse siger hvorfor, eller advarer, før det sker. 2 dB er omkring en tredjedel af lyset væk: et godt stykke over de få tiendedele af en dB, en sund forbindelse svinger med fra dag til dag, og tidligt nok til at rense et stik, før forbindelsen mister sin margin. Ingen af dem kan udløses på en enhed, der ikke rapporterer nogen optik.

Når du har tilføjet pakken, vælger du alvorsgrader og vagtpolitikker for hvert kriterie som sædvanligt; tærsklerne kan redigeres som ethvert kriterie, du selv bygger.

## SNMP-traps

Polling fanger et problem ved næste polling; traps fanger det på sekunder. Hver sonde kører en SNMP-trapmodtager, der tager imod v1-, v2c- og v3-traps og -informs og videresender dem til OneUptime. Den kvitterer for hver inform, den tager imod, så enheden holder op med at sende den igen.

```mermaid title="Fra en trap til en hændelse"
flowchart TB
    Device["Netværksenhed"]
    Probe["Sondens trapmodtager<br/>UDP 162"]
    Match["OneUptime matcher<br/>kilde-IP'en med en enhed"]
    Monitors["Enhedens netværks-<br/>enheds-monitorer"]
    Incident["Hændelse eller advarsel"]
    Device -->|"Trap"| Probe
    Probe -->|"Videresendt"| Match
    Match --> Monitors
    Monitors -->|"Kriterie opfyldt"| Incident
```

### Slå trapmodtageren til

Modtageren er slået til som standard og lytter på UDP 162. Konfigurér den på sonden med miljøvariabler:

| Miljøvariabel | Beskrivelse | Standard |
| --- | --- | --- |
| `PROBE_SNMP_TRAP_RECEIVER_ENABLED` | Sæt til `false` for at slå trapmodtageren fra. | `true` |
| `PROBE_SNMP_TRAP_RECEIVER_PORT` | Den UDP-port, modtageren lytter på. | `162` |
| `PROBE_SNMP_TRAP_RATE_LIMIT_PER_MINUTE` | Hvor mange traps den videresender pr. minut, før den smider resten væk. | `300` |
| `PROBE_SNMP_ENGINE_ID` | Sondens SNMPv3-engine-ID i hex (5 til 32 oktetter). Sæt den kun for at beholde engine-ID'et for en modtager, som denne sonde erstatter. | Afledt af sondens ID |

Grænsen gælder for alle enheder tilsammen. Når den er brugt op, kommer traps fra en enhed, der har sendt mindre end en tiendedel af den, stadig igennem, op til lige så mange igen for alle sådanne enheder, så én støjende enhed ikke lukker munden på de andre. Sonden smider resten væk og logger hvor mange, og hvilken adresse der sendte flest. Den kvitterer ikke for en inform, den smider væk, så enheden sender den igen.

Med værtsnetværk, som alle opsætninger på siden [Brugerdefinerede sonder](/docs/probe/custom-probe) bruger, modtager sonden traps på værtens egen adresse. Uden det skal du publicere UDP-porten, så traps kan nå den:

```bash
docker run ... -p 162:162/udp oneuptime/probe
```

Uden for Docker kræver en port under 1024 forhøjede rettigheder: kør sonden med dem, eller sæt `PROBE_SNMP_TRAP_RECEIVER_PORT` til en port over 1024, og send dine enheders traps dertil. En mislykket bind logges og påvirker aldrig polling. Sondens side nævner en port, den ikke kan åbne, og sonden prøver igen hvert 30. sekund.

`probe-1`, den sonde, en selvhostet OneUptime kører med Docker Compose, bruger serverens eget netværk og tager imod traps på dens port 162. Holder et andet program på serveren den port, så sæt `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_PORT=1162` i `config.env`, kør `npm start`, og send dine enheders traps til port 1162. `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_ENABLED=false` slår dens trapmodtager fra.

Peg derefter dine enheders trapdestination mod sonden; på Cisco IOS for eksempel:

```text
snmp-server host <probe-ip> traps version 2c <community>
```

### SNMPv3-traps og -informs

En SNMPv3-trap er signeret, og som regel krypteret, med en brugers nøgler, så en sonde tager kun imod en fra en bruger, den kender: SNMPv3-loginoplysningerne for de enheder, der er tildelt den, og standard-loginprofilen for hver lokation, som den er **Standardsonde** for. Hver enheds egne SNMP-loginoplysninger, dens loginprofil og dens lokations standard tæller alle, så en enhed, der polles over v2c, kan stadig sende sine traps som lokationens SNMPv3-bruger, og en enhed, der ikke er tilføjet endnu, kan sende sine traps som sin lokations. Der skal ikke sættes noget op på sonden:

1. Giv enheden, dens loginprofil eller dens lokation den SNMPv3-bruger, som enheden sender sine traps som: brugernavn, sikkerhedsniveau og protokoller til godkendelse og privatliv med deres adgangsfraser (se [SNMP-loginoplysninger og loginprofiler](#snmp-loginoplysninger-og-loginprofiler)).
2. Peg enhedens SNMPv3-traps mod sonden. På Cisco IOS for eksempel:

   ```text
   snmp-server group TRAPS v3 priv
   snmp-server user san-monitor TRAPS v3 auth sha <auth-passphrase> priv aes 128 <priv-passphrase>
   snmp-server host <probe-ip> traps version 3 priv san-monitor
   ```

OneUptime giver hver sonde dens SNMPv3-brugere hvert tredivte sekund, så ændrede loginoplysninger, en ændret profil eller en enhed, der flyttes til en anden sonde, gælder inden for et minut, mens modtageren bliver ved med at lytte. Loginoplysningerne forbliver krypteret i hvile, som ved polling, og sonden holder dem kun i hukommelsen og logger dem aldrig.

Hver bruger følger med adresserne på de enheder, der har den, og sonden prøver først brugerne på de enheder, der har kildeadressen for en trap, derefter de andre, højst 64 brugere med samme navn pr. trap. En enhed, der er tilføjet med sit DNS-navn, medbringer den adresse, dens navn slås op til, slået op igen hvert femte minut, så dens bruger prøves først, uanset hvor mange enheder der deler dens brugernavn, som når en bruger for hele flåden har en adgangsfrase pr. lokation.

**Hvilke nøgler der når hvilken sonde.** En sonde får præcis disse SNMPv3-brugere og ingen andre:

| Loginoplysninger | Gives til |
| --- | --- |
| En enheds egne SNMPv3-loginoplysninger | Den sonde, enheden er tildelt. |
| Den loginprofil, en enhed angiver | Den sonde, enheden er tildelt. |
| En lokations standard-loginprofil | Sonden for hver enhed på lokationen og lokationens egen **Standardsonde**, allerede før en enhed på lokationen er tilføjet. |

Et projekts øvrige loginprofiler, en anden lokations standard og standarden for en lokation, der kun arver sin sonde fra en overordnet lokation, når ingen sonde. Et projekts brugere når aldrig et andet projekts sonde. En global sonde får brugerne fra hvert projekt, der bruger den, hver med de projekter, der har den, og en trap, der er signeret med en af dem, gemmes kun i et projekt, hvis egne loginoplysninger signerede den: et projekts enheder får aldrig et andet projekts traps, uanset hvilken adresse de sender fra.

Modtageren tager imod de protokoller, som polling bruger: MD5, SHA-1, SHA-256 og SHA-512 til godkendelse og DES, AES-128 og AES-256 til privatliv. En trap skal komme med mindst den sikkerhed, dens bruger er sat op til: en authPriv-brugers traps afvises, hvis de kommer ugodkendte eller ukrypterede.

**Traps, informs og sondens engine-ID.** En trap godkendes med enhedens eget SNMP-engine-ID, så der er intet at sætte op. En inform godkendes med sondens engine-ID, som de fleste enheder selv finder. Nogle skal have det tastet ind: På Cisco IOS skal du angive `snmp-server engineID remote <probe-ip> <engine-id>`, før du opretter brugeren. Åbn **Monitorer → Indstillinger → Sonder**, og vælg sonden: Dens kort **SNMP-traps** viser engine-ID'et, så det kan kopieres. En global sondes står i kolonnen **SNMPv3-engine-ID** i listen **Globale sonder** samme sted og på siden **Protokoller** for hver enhed på den. Det er afledt af sondens ID og forbliver derfor det samme på tværs af genstarter, opgraderinger og replikaer af sonden; sæt `PROBE_SNMP_ENGINE_ID` for at vælge et andet.

Informs kvitteres, både for v2c og v3. En inform, der sendes igen, fordi dens kvittering gik tabt, kvitteres igen og registreres én gang.

**Tidsvinduet.** Ligesom `snmptrapd` fra Net-SNMP afviser modtageren en trap, hvis engine-boots og -tid går mere end 150 sekunder tilbage i forhold til enhedens seneste trap: en afspillet eller forsinket kopi, eller en enhed, der genstartede uden at tælle genstarten i sine engine-boots. En inform skal ligge inden for 150 sekunder af sondens egen tid.

**Afviste SNMPv3-traps** sendes aldrig videre, og intet af deres indhold gemmes eller logges: kun hvor de kom fra, hvilken bruger de blev sendt som, og hvorfor. Sondens kort **SNMP-traps** viser dem fra det seneste døgn, fx “12 SNMPv3-traps fra 10.20.0.5 mislykkedes: ukendt bruger “san-monitor””, hver med de enheder, den kom fra, med links til deres sider, og det, der skal ændres. Kortet nævner kun de enheder, du må læse, så den, der må læse sonden, men ikke dens enheder, ser hver afvisning under dens adresse. En enheds sider **Oversigt** og **Protokoller** siger det samme om de traps, der kom fra enheden: fra dens værtsnavn, fra en af dens **Andre adresser** eller fra den adresse, dens DNS-navn slås op til, hvilket OneUptime gør, når det matcher traps med enheder. Dér viser en inform, der er sendt til et andet engine-ID, sondens engine-ID sammen med den, så det kan kopieres. En trap, der tages imod fra den adresse som den bruger, rydder det.

En sonde, der kører flere replikaer, har en trap-modtager i hver, og hver ser kun de traps, der når frem til den. Kortet viser dem alle samlet: afvisningerne fra hver replika, talt sammen på tværs af dem, hvornår en af dem sidst tog imod en trap, og hvorfor en af dem ikke kan lytte, hvis en ikke kan. En replika, der holder op med at rapportere, fx en pod, der er blevet udskiftet, falder ud inden for to minutter.

En global sonde betjener mange projekter, så den har intet sådant kort. Det, den afviser, deles op efter projekt, når det ankommer, og hvert projekt ser kun afvisningerne fra sine egne enheders adresser, indtastet eller slået op ud fra deres DNS-navne, på de enheders sider. En afvisning fra en adresse, som ingen enhed på sonden har, eller som enheder fra mere end ét projekt har, uanset hvordan hver af dem har den, vises ikke for noget projekt: et DNS-navn, der slås op til en adresse, som en enhed i et andet projekt har, viser afvisningen for ingen af dem. En trap, der er sendt som et brugernavn, dit projekt ikke har, vises som en ukendt bruger, uanset hvad sonden ellers fandt, da det er det, dit projekt ville ændre.

| Årsag | Hvad der skal ændres |
| --- | --- |
| Ukendt bruger | Ingen enhed på sonden har en SNMPv3-bruger med det navn. Føj den til enhedens loginoplysninger, dens loginprofil eller dens lokations standard, eller ret navnet på enheden. |
| Forkert adgangsfrase eller protokol til godkendelse | Gør enhedens adgangsfrase og protokol til godkendelse ens med dem, OneUptime har for brugeren. |
| Forkert adgangsfrase eller protokol til privatliv | Gør enhedens adgangsfrase og protokol til privatliv ens med dem, OneUptime har for brugeren. |
| Uden for tidsvinduet | Enhedens engine-ur gik baglæns. Dens traps tages imod igen, så snart den tæller en genstart i sine engine-boots. |
| Sendt til et andet engine-ID | En inform blev sendt til et andet engine-ID end sondens. Giv enheden sondens engine-ID. |
| Mindre sikkerhed, end brugeren er sat op til | Indstil enhedens sikkerhedsniveau for traps til det, OneUptime har for brugeren. |

I trap-historikken siger en SNMPv3-trap, hvad der ankom, ved siden af dens OID og varbinds: version 3, den bruger, den blev godkendt som, om den også var krypteret, og engine-ID'et for den enhed, der sendte den.

### Sådan knyttes traps til monitorer

Traps matches gennem enhedsinventaret:

1. En trap ankommer til en sondes modtager, som venter op til et sekund på andre og videresender dem samlet til OneUptime i den rækkefølge, den modtog dem.
2. OneUptime leder efter de netværksenheder, der er tildelt den sonde, hvis værtsnavn, eller en af hvis **Andre adresser**, er trappens kilde-IP-adresse, eller hvis DNS-navn slås op til den.
3. Trappen logges i enhedens traphistorik, og hver netværksenheds-monitor på en matchende enhed vurderer den mod sine kriterier, typisk et filter **SNMP-trap modtaget (trap-OID)**. På en selvhostet server med telemetri-indtagelse slået fra (`DISABLE_TELEMETRY_INGESTION=true`) logges traps ikke, men monitorerne vurderer dem stadig og opretter hændelser og advarsler. En traps log går gennem projektets [drop-filtre og scrub-regler](/docs/telemetry/drop-filters-and-scrub-rules) og dets [logpipelines](/docs/telemetry/log-pipelines) som enhver anden log; monitorerne vurderer selve trappen, også når dens log bliver droppet.

Matchning sker på adresse, ikke på loginoplysninger, så en enhed kun med ping kan stadig modtage v1- og v2c-traps: en enhed, du ikke har læseloginoplysninger til, kan stadig sende dem. En SNMPv3-trap kræver desuden den bruger, den er signeret med (se [SNMPv3-traps og -informs](#snmpv3-traps-og-informs)), og matches derefter også på sin adresse, og på hvem der signerede den, når enheder deler adressen. Registrér enheden med den adresse, den sender traps fra, eller tilføj den adresse til dens **Andre adresser** på dens side **Indstillinger**. Generiske SNMPv1-traps (coldStart, linkDown, linkUp og så videre) omsættes til deres standard-SNMPv2-notifikations-OID'er, så linkDown matcher trap-OID `1.3.6.1.6.3.1.1.5.3` uanset SNMP-version.

En enhed, der er tilføjet med sit DNS-navn, matches på den adresse, hvor dens sonde senest pollede den, og på den adresse, dens navn slås op til, hvilket OneUptime gør med serverens egen resolver, når ingen enhed har trappens adresse som værtsnavn eller blandt sine **Andre adresser**. Det slår en sondes navne op to ad gangen, så resten af serveren aldrig venter på dem. Hvert svar gemmes i fem minutter og slås derefter op igen i baggrunden, mens det stadig gælder, og så længe DNS ikke svarer, gælder det seneste svar videre i op til et døgn. Et navn, der ikke får svar, forespørges igen efter tredive sekunder. En trap, der kan være fra en enhed, hvis navn endnu ikke har fået svar, venter på svaret i op til ti minutter, og de traps, der kommer efter den fra samme adresse, venter bag den, så de vurderes i rækkefølge. Syslog-beskeder og flowposter, som sonden sender videre, matches på samme måde, men venter højst fem sekunder; navne, der ikke har fået svar inden da, bliver ved med at blive slået op for dem, der følger.

**Enheder, der sender fra én adresse.** Nogle enheder sender deres traps fra en adresse, de deler: blades fra deres chassis' administrationsadresse, klyngemedlemmer fra en virtuel adresse, enheder bag en NAT. En v1- eller v2c-trap bærer intet andet end den adresse og går til hver enhed, der har den, så en monitor for hver af dem kan oprette en hændelse. En SNMPv3-trap er signeret og går til den enhed, den kom fra. Af de enheder, der har dens adresse, går den kun til dem i et projekt, hvis loginoplysninger signerede den, derefter til den, hvis polling læser det engine-ID, den blev sendt fra, derefter til den, der har de loginoplysninger, der signerede den. En enheds **Oversigt** viser dens eget **SNMPv3-engine-ID**, så snart en polling læser det, uanset hvilken SNMP-version enheden polles med: en SNMPv3-polling får det fra enhedens agent, og en v1- eller v2c-polling beder agenten om dens `snmpEngineID` via enhedens community eller, når communityens SNMP-visning udelader det, via SNMPv3-engine-discovery på enhedens adresse, som ikke kræver loginoplysninger. Kun enhedens egen polling sætter det, aldrig en trap. Giv derfor hver enhed sin egen SNMPv3-bruger, eller lad dens polling læse dens engine-ID: enheder, der deler en lokations standardbruger, skelnes, så snart alle på nær én er blevet pollet. En trap, som intet skelner, går til hver enhed, der har adressen, ligesom en v2c-trap.

**En enhed, der ikke er tilføjet endnu.** En trap fra en adresse, der ikke er nogen enheds, gemmes som fra en ukendt kilde, og netværkets side **Begivenheder** viser adressen under **Sender syslog eller SNMP-traps, endnu ikke en enhed**, uanset om trappen er en begivenhed eller en leverandørs egen trap, der kun er i Protokoller. **Tilføj som enhed** dér eller på dens begivenhed åbner formularen med adressen og sonden udfyldt. På et projekts egen sonde gemmes hver sådan trap. På en global sonde gemmes kun en SNMPv3-trap, der er signeret med ét projekts loginoplysninger, i det projekt, så længe det har en enhed på sonden eller en lokation, som den er standardsonde for: en v1-, v2c- eller ugodkendt trap kunne komme fra hvem som helst og gemmes ingen steder. En trap, der er signeret med en lokations standard-loginprofil, udfylder også den lokation, så den nye enhed polles af lokationens standardsonde med den profil, ligesom dens naboer.

#### Eksempel: opret en hændelse ved linkDown

- **Filtertype**: SNMP Trap Received (Trap OID)
- **Filterbetingelse**: Lig med
- **Værdi**: `1.3.6.1.6.3.1.1.5.3`

Filteret tilbyder også Indeholder, Starter med og Slutter med, så ét kriterie kan matche en familie af enterprise-traps efter OID-præfiks.

#### Eksempel: skeln mellem begivenheder, der deler én trap-OID

Nogle producenter sender hver begivenhed som den samme trap og lægger begivenheden i en tekst-varbind: hver meddelelse fra en Sophos Firewall er `sfosNotification` (`1.3.6.1.4.1.2604.5.1.8.1.1`) med beskeden i `sfosTrapMessage` (`1.3.6.1.4.1.2604.5.1.8.1.2`). Kombinér de to i ét kriterie:

- **SNMP-trap modtaget (trap-OID)**: Lig med `1.3.6.1.4.1.2604.5.1.8.1.1`
- **Varbind-værdi for SNMP-trap**: varbind-OID `1.3.6.1.4.1.2604.5.1.8.1.2`, Indeholder `IPSec`

Et negativt filter (Indeholder ikke, Ikke lig med, Er tom) er kun opfyldt, når ingen varbind inden for omfanget matcher dets positive form. Lad varbind-OID'en være tom for at søge i hver varbind, trappen bærer.

## Skabelonvariabler til advarsler

Hændelses- og advarselsskabeloner på en netværksenheds-monitor kan bruge disse variabler:

| Variabel | Beskrivelse |
| --- | --- |
| `{{isOnline}}` | Om enheden kan nås via ping eller SNMP (true eller false) |
| `{{responseTimeInMs}}` | SNMP-walkets tid i millisekunder |
| `{{failureCause}}` | Fejlmeddelelsen, når SNMP-walket fejlede |
| `{{isTimeout}}` | Om SNMP-walket fik timeout (true eller false) |
| `{{oidResponses}}` | OID-svarene som et array |
| `{{OID_NAME}}` | Én OID's værdi efter dens navn: `{{sysUpTime}}` |
| `{{sysName}}` | Enhedens navn fra SNMP-systemgruppen |
| `{{sysDescr}}` | Enhedens beskrivelse fra SNMP-systemgruppen |
| `{{sysObjectId}}` | Producentens enterprise-OID (enhedens fingeraftryk) |
| `{{sysLocation}}` | Enhedens placering fra SNMP-systemgruppen |
| `{{downInterfaces}}` | De interfaces, der er administrativt oppe, men driftsmæssigt nede, hver med `name`, `alias` og `interfaceIndex` |
| `{{interfacesTotal}}` | Hvor mange interfaces der blev walket |
| `{{interfacesUp}}` | Interfaces, der er administrativt og driftsmæssigt oppe |
| `{{interfacesDown}}` | Interfaces, der er administrativt oppe, men driftsmæssigt nede |
| `{{interfaceWalkFailure}}` | Fejlmeddelelsen, når interface-walket fejlede |
| `{{trapOid}}` | Trappens OID, ved tjek som en trap udløste |
| `{{trapSourceIp}}` | Den adresse, trappen kom fra, ved tjek som en trap udløste |
| `{{trapVarbinds}}` | De varbinds, trappen bar, hver med `oid` og `value` |
| `{{trapInterface}}` | Den grænseflade, en trap handler om: navnet, den bærer, eller det, enhedens gennemgang registrerede for dens indeks |
| `{{trapAlarmCounter}}` / `{{trapAlarmDirection}}` | Ved en RMON-alarm (en MDS-port-monitor-alarm) tælleren, der krydsede sin tærskel, og `rising` eller `falling` |
| `{{trapAlarmValue}}` / `{{trapAlarmThreshold}}` | Ved en RMON-alarm tællerens værdi og den tærskel, den krydsede |
| `{{tables.<key>.rowCount}}` | De rækker, der blev walket i en [SNMP-tabel](#snmp-tabeller), efter dens nøgle: `{{tables.ipsec_tunnels.rowCount}}` |
| `{{tables.<key>.unhealthyRowCount}}` / `{{tables.<key>.unhealthyRows}}` | Rækkerne med en status uden for deres sunde værdier, hver med `name`, `index` og `values.<column>` |
| `{{tables.<key>.rows}}` | Hver række (op til 50), hver med `name`, `index` og `values.<column>`, med kolonnenavne med små bogstaver og mellemrum som `_` |
| `{{snmpTable}}` / `{{snmpTableRow}}` | Ved en advarsel pr. række (Row `*`), den tabel og den række, det handler om |

`{{isOnline}}` udfyldes ved hver polling. Alle andre variabler kommer fra SNMP-walket, så ved en polling kun med ping er de alle tomme: skriv skabeloner, der indleder med `{{isOnline}}` og enhedens navn, hvis en politiks omfang kan omfatte enheder uden loginoplysninger. Interface- og systemvariablerne kræver også interface-walk slået til, og trapvariablerne sættes kun, når en trap udløste tjekket. En hændelsestitel som denne:

```text
{{downInterfaces.0.name}} on {{sysName}} is down
```

bliver til "Gi0/1 on core-switch-01 is down". [Skabeloner til hændelser og advarsler](/docs/monitor/incident-alert-templating) forklarer skabeloner generelt.

## Netværkstopologi

**Netværk → Topologi → Enhedstopologi** er et live kort over dit netværk, bygget ud fra de LLDP-naboer, som interface-walks indsamler, med CDP tilføjet i Cisco-miljøer. Administrerede enheder er udfyldte, og ikke-administrerede LLDP-peers er hule; en knudes farve er dens enheds status, og et klik på en administreret enhed åbner den.

For at kortet fyldes ud:

- Giv enhederne SNMP-loginoplysninger. Nabotabeller kommer fra walket, så en enhed kun med ping vises på kortet, men rapporterer ingen egne naboer.
- Hold **Walk Interfaces** slået til i enhedernes pollingindstillinger: nabotabellerne walkes sammen med interfaces.
- Slå LLDP, eller CDP på Cisco-enheder, til på enhederne selv.
- På et Meraki-netværk skal du forbinde dashboardet. En [Meraki-forbindelse](/docs/monitor/network-traffic#cisco-meraki-uden-netflow) tegner de kabler, Meraki kender, også dem til en MX, der kun svarer på ping.

Klik på en ikke-administreret peer, og **Føj til overvågning** registrerer den som en sonde-pollet enhed. Den tager den sonde, som dens naboer er enige om, så den pinges fra sin første polling, og du kan tilføje loginoplysninger senere, hvis den viser sig at have SNMP.

### Former og ikoner for enhedsroller

Hver enhedsrolle har en form og kan have et ikon tegnet indeni, begge sat under **Netværk → Indstillinger → Enhedsroller**. Formen siger, hvor en enhed sidder i netværket, og ikonet siger, hvad den er, så roller med samme form, som en printer, en kiosk og en kasse, kan skelnes med et blik.

Vælg et ikon blandt de 29, OneUptime tegner: **På kortet** viser rollen, som kortet vil tegne den, og **Fjern ikon** giver rollen kun sin form. En ny rolle starter på det ikon, dens navn foreslår, så "Lobby Kiosk" starter på kiosken. De indbyggede roller har ikoner, og roller oprettet før ikonerne fik det ikon, deres navn foreslår, når det foreslår et.

Kortet tegner ikonet, så snart du zoomer nok ind til at læse navne, i stedet for antallet af interfaces, som bliver i værktøjstippet og i panelet. Ikonet er også i forklaringen, i PDF-eksporten, i enhedslisten og på hver enheds sider. Ikonerne tegnes af OneUptime og uploades ikke, så de får enhedens statusfarve, forbliver skarpe ved enhver zoom og udskrives, som de vises.

Gennem API'et tager en rolles `topologyIcon` en af disse nøgler: `router`, `switch`, `firewall`, `wireless-access-point`, `load-balancer`, `modem`, `cellular`, `internet`, `cloud`, `server`, `virtual-machine`, `storage`, `desktop`, `laptop`, `mobile-phone`, `tablet`, `ip-phone`, `printer`, `camera`, `display`, `speaker`, `barcode-scanner`, `pos-terminal`, `kiosk`, `ups`, `power`, `sensor`, `iot-device` og `door-access`. Store og små bogstaver er ligegyldige, en tom værdi fjerner ikonet, og enhver anden værdi afvises.

### Opdagede enheder

**Netværk → Topologi → Opdagede enheder** viser hver enhed, dine switches, routere og netværkscontrollere har set, overvåget eller ej. Listen åbner på **Ikke overvåget**, de enheder, der endnu skal tages stilling til; **Overvåget**, **Skjult på kortet** og **Alle** viser resten. Kortets knap **Opdagede enheder** åbner den og siger, hvor mange enheder der ikke overvåges; på en lokations kort åbner den lokationens liste. En enheds **Navn** er den klassificering, du gav den med **Rediger klassificering**, ellers dens værtsnavn, IP-adresse eller MAC-adresse, aldrig dens producent. Ved siden af står **IP-adresse**, **MAC-adresse**, **Leverandør**, **Set på** (switchen, dens port og VLAN'et), **Sidst set** og **Tilstand**: **Overvåget**, med et link til enheden, **Kun opdaget**, **Skjult på kortet** eller **Ikke set for nylig**. Søgningen finder en enhed på dens navn, IP-adresse, leverandør eller MAC-adresse, med eller uden skilletegn. **Sidst set** siger, hvornår en enhed sidst var der.

Vælg enheder, eller hver enhed, der matcher søgningen, og derefter:

- **Føj til overvågning** importerer dem, som en scannings værter importeres (se [Import af det, en scanning fandt](#import-af-det-en-scanning-fandt)), med de samme valg: hvor ofte de tjekkes, og om hver får en monitor fra en monitorskabelon. En **Enhedsrolle** siger, hvad de er, og en **SNMP-legitimationsprofil** gennemgår dem; uden profil pinges en enhed og gennemgås med sin lokations standardprofil, når lokationen har en. Hver enhed kommer på den lokation, hvor den blev set, beholder den MAC-adresse, den blev set med, og polles af sonden for den switch, der så den. En enhed, der allerede er tilføjet, men endnu ikke har en monitor, får en fra den valgte skabelon, og intet andet ved den ændres: Vinduet nævner de nye enheder og dem, der får en monitor, hver for sig og åbner på **En monitor for hver enhed**, når alle de valgte enheder allerede er tilføjet. En enhed, der allerede har en monitor, udelades, og det samme gør en enhed, der endnu ikke har en IP-adresse, indtil en routers ARP-tabel eller en netværkscontroller rapporterer en: Vinduet nævner begge, med grunden. Intet tilføjes to gange: En enhed, hvis MAC-adresse allerede tilhører en enhed i projektet, eller hvis IP-adresse allerede tilhører en enhed på dens lokation, viser **Allerede tilføjet**. Importen kører på serveren, så du kan lukke vinduet: Listen viser importen, indtil den er færdig.
- **Skjul på kortet** fjerner dem fra topologikortet for alle i projektet, når du har bekræftet. Intet slettes, og en overvåget enhed skjules aldrig: Kortet tegner den som den enhed, den er, og dens overvågning ændres ikke. **Vis på kortet** sætter dem tilbage, og **Vis dem** ved kortets antal skjulte knuder viser alle skjulte knuder i projektet igen på én gang.

En rækkes egne knapper gør det samme for én enhed. På kortet står en knudes IP-adresse under dens navn, og søgningen finder også en knude på dens IP-adresse eller MAC-adresse, uanset hvordan en switch skrev den. Klik på en opdaget enhed på kortet, og dens panel tilbyder **Føj til overvågning**, som tilføjer den på samme måde, og **Skjul på kortet**.

En enhed, der ikke er set i 30 dage, fjernes fra listen og kortet, medmindre den overvåges, er klassificeret eller er tilføjet eller ændret af nogen. Linjen under listen siger, hvor længe enheder bliver; Projektejere og Projektadministratorer ændrer det under **Yderligere indstillinger → Usete enheder → Fjern efter**: 7, 14, 30, 60, 90, 180 eller 365 dage eller **Aldrig**. Listen kontrolleres hver time, og intet, som en switch eller controller har set, fjernes, mens den ikke rapporterer noget. En fjernet enhed, der ses igen, kommer tilbage som ny og vises på kortet, også selvom den var skjult før. Fjernede enheder bliver i databasen i 30 dage og slettes derefter permanent, på alle installationer, også selvhostede.

### Vælg det layout, kortet åbner med

**Map options → Arrange the map** lægger kortet ud som **Automatisk**, **By network layer**, **Concentric**, **Hub and spoke** eller **Parent and child**. Kortet åbner med det layout, der er mærket **Standard**: **Automatisk** for alle enheder og **By network layer** for en lokation, medmindre dit projekt har valgt et layout for alle. Alle kan skifte layout, mens de kigger; næste gang åbner kortet igen med standarden.

Projektejere og Projektadministratorer vælger standarden: skift til et layout, og vælg **Make default for everyone**. Derefter åbner hver visning af enhedskortet med det: **Enhedstopologi**, en lokation på **Kort** og fanen **Netværk** under **Topologi**. På standardlayoutet sender **Clear default** hvert kort tilbage til dets egen standard. Flyttede positioner gemmes for hvert layout i din browser, så kortet åbner med den opstilling, du lavede i det layout.

### Find rundt i et stort netværk

I layoutet **Parent and child** tegner en enhed med seks eller flere enheder, der ikke har noget under sig, dem som et kompakt gitter under sig i stedet for én lang række, forbundet med retvinklede linjer, der ikke krydser nogen enhed eller noget navn. Layoutet vælger den gitterform, der får hele kortet til at passe på skærmen i den største størrelse.

En enhed med noget under sig har en knap `−` under sit navn: vælg den for at folde grenen sammen til enheden og antallet af enheder i den, f.eks. `+24`, og vælg antallet for at folde den ud igen. **Fold alle grene sammen** og **Fold alle grene ud** ved siden af zoomknapperne folder kortet sammen til et overblik og ud igen. Din browser husker sammenfoldede grene for hver lokation.

For at se én gren for sig selv skal du klikke på dens enhed og vælge **Vis kun denne gren**. Kortet viser så enheden og alt under den, med stien fra toppen af netværket øverst: vælg et trin for at udvide visningen til den enheds gren, eller **Vis hele kortet** for at se alt igen.

Søgningen flytter kortet til de enheder, den finder. Pilene ved siden af antallet af match, eller Enter i søgefeltet, går til hvert match efter tur og markerer det med en ring. I layoutet **Parent and child** forbliver stien fra toppen af netværket ned til hvert match fremhævet, og et match i en sammenfoldet gren tælles også med, med en knap, der åbner de grene, det ligger i.

Når du har trukket enheder, skifter en kontakt øverst på kortet mellem **Tilpasset layout · 2 flyttet** og **Oprindeligt layout**: det oprindelige layout er kortet, som OneUptime placerer det, og dit tilpassede layout bevares, indtil du skifter tilbage. **Reset layout** kasserer det.

### Eksportér kortet som PDF

**Eksportér PDF**, øverst på kortet, downloader det kort, du kigger på, som en PDF, du kan vedhæfte en vurdering, en ændringsanmodning eller en hændelsesgennemgang, eller læse offline. Hver visning af enhedskortet har den: **Enhedstopologi**, en lokation på **Kort** og fanen **Netværk** under **Topologi**.

PDF'en indeholder:

- Hele kortet, ikke kun den del, der er på skærmen, tegnet som vektorer, så det forbliver skarpt ved enhver zoom. Hver enhed har sit navn, formen for sin type med sin rolles ikon indeni og farven for sin status (Up, Down eller Unknown). Hver forbindelse tegnes i sin tilstand, og enheder uden forbindelser grupperes under **Not linked to anything**.
- Din visning af det: det layout, du valgte, de enheder, du trak, og dine filtre — skjulte knudetyper, endepunkternes VLAN, et tilstandsfilter eller en søgning, som toner de enheder, der ikke matcher, ned. Sidehovedet siger, hvilke filtre der var slået til.
- Signaturforklaringen og et sidehoved med projektet, lokationen og tidspunktet for eksporten.
- To tabeller: hver enhed (type, slags, status, producent og model, adresse, interfaces og antal forbindelser), og hver forbindelse (porten i hver ende, dens tilstand, dens udnyttelse og hvordan den blev fundet).

En lille lokation fylder én A4-side. Et større netværk får en større første side, så enhedsnavne forbliver læselige, når du zoomer ind, og tabellerne følger på A4-sider. PDF'en er altid lys, uanset hvilket tema du bruger, og laves i din browser ud fra kortet på skærmen. Dens tekst er på engelsk: navne i skrifttyper, som dens indbyggede skrifttype ikke kan tegne, såsom kinesisk, japansk eller kyrillisk, erstattes, og PDF'en siger det.

### Ping og traceroute fra kortet

Et klik på en administreret enhed på kortet åbner dens skuffe, og skuffens sektion **Forbindelse** besvarer de to spørgsmål, der som regel følger efter "er den oppe?": hvordan har den haft det, og kan jeg nå den lige nu.

- **Round-trip time, past hour** er en lille graf over enhedens ping-svartid fra dens egne pollinger, med den aktuelle, gennemsnitlige og højeste værdi under og timens værste pakketab ved siden af. **Åbn metrikker** åbner enhedens side **Metrikker**. En enhed, der ikke er pinget i den seneste time, viser **No ping data in the last hour.**
- **Ping** sender fem ICMP-ekkoforespørgsler til enheden og rapporterer, om den svarede, den mindste, gennemsnitlige og største svartid, jitter og pakketab. En enhed, der svarer på nogle af dem, rapporteres som tilgængelig, med pakketab.
- **Traceroute** rapporterer stien fra sonden til enheden hop for hop — hopnummeret, den vært, der svarede, og dens svartid —, med hop uden svar markeret `* * *` og, når ruten ikke nåede enheden, det hop, hvor den brød sammen.

Begge kører fra enhedens tildelte sonde, ikke fra OneUptime-serveren, så svaret er udsigten fra der, hvor enheden faktisk overvåges. Sonden henter forespørgslen inden for cirka ti sekunder, og resultatet vises, så snart den rapporterer tilbage. Hvis sonden ikke har svaret inden for to minutter, siger skuffen det og foreslår at kontrollere, at sonden er online og kører en version, der understøtter diagnostik. En enhed uden sonde viser en note, der peger på dens side **Indstillinger**, i stedet for knapperne. At køre en diagnostik kræver rettigheden **Create Network Device Diagnostic**, som Projektmedlemmer har; uden den er knapperne skjult, men svartidsgrafen vises stadig.

Resultater gemmes i to dage og slettes derefter. De samme værktøjer findes på enhedens oversigt, på kortet **Forbindelse** lige under dens status og dens åbne hændelser og advarsler, til når du kommer til enheden i stedet for til kortet. **Ping** og **Traceroute** sidder i kortets hoved, og ved siden af svartidsgrafen viser **Seneste tjek** enhedens seneste ping eller traceroute fra den seneste time, din egen eller en kollegas: hvor længe siden den kørte, hvem der kørte den, og hvad den fandt. Et tjek, der stadig venter på sin sonde, samles op, når siden åbnes, og resultatet vises, så snart sonden rapporterer tilbage. Uden rettigheden er knapperne skjult, men det seneste tjek vises stadig.

### Enheder kun med ping og deres switchport

En kasse, et håndsæt, en kiosk eller et kamera taler hverken LLDP eller CDP, så intet, de rapporterer, kan placere dem på kortet. Deres switch ved det dog: hver walket switch rapporterer sin forwardingtabel, hvilken MAC den lærte på hvilken port, og kortet bruger det til at tegne enhedens kabel, fra switchen til enhedens egen knude, med den port og det VLAN, den blev lært på. Forbindelsen udledes af det seneste walk, hver gang kortet indlæses, så når enheden flytter til en anden port eller switch, følger kortet med ved næste polling.

For det skal kortet vide, hvilken lært MAC der er enhedens. Der er to måder, og du har sjældent brug for nogen af dem i hånden:

- Fra en ARP-tabel: når en router på lokationen, eller en hvilken som helst walket enhed, hvis walk returnerer en ARP-tabel, har **Collect Connected Endpoints** slået til, binder tabellen hver adresse til en MAC, og en registreret enhed, hvis værtsnavn er den adresse, får sin **MAC-adresse** udfyldt. En MAC, der er lært på denne måde, rettes, når et senere walk binder adressen til en anden MAC; en MAC, du selv har skrevet, røres aldrig. Enheder, der er registreret efter IP-adresse, som discovery importerer dem, behøver intet andet.
- Ved at skrive den: sæt **MAC-adresse** på enheden, på dens side **Indstillinger** eller kortet på oversigten, når dens værtsnavn er et DNS-navn, eller ingen router på lokationen walkes. Alle de sædvanlige skrivemåder accepteres.

Den switch, enheden hænger på, skal også have **Collect Connected Endpoints** slået til: det er derfra, porten kommer. Adresser matches inden for enhedens lokation, da hver filial har en `10.0.0.5`; en MAC matcher uanset lokationen.

En [Meraki-forbindelse](/docs/monitor/network-traffic#cisco-meraki-uden-netflow) klarer alt dette, uden at noget skal slås til. Merakis klientliste viser, hvilken switch og port hver klient er på, så en enhed placeres, så snart den switch er en netværksenhed her, på samme lokation. Listen giver også enheden dens MAC-adresse, og det, Meraki kalder en klient, er enhedens navn under **Opdagede enheder** og på kortet, medmindre du giver den din egen klassificering. Den læses hver anden time, så en ny enhed kan være så længe om at dukke op. Så længe Meraki rapporterer en klient, går dens port forud for en gennemgået forwarding-tabel, fordi Meraki kan skelne en adgangsport fra et uplink. En Wi-Fi-klient placeres kun på sit adgangspunkt, når den er en enhed her: Telefonerne på et gæstenetværk holdes uden for kortet.

Enhedens oversigt har et kort **Forbundet til**, der nævner switchen, porten og VLAN'et. En switch, router eller firewall, der rapporterer sine naboer over LLDP eller CDP, viser dem der i stedet: sin egen port, naboen (et link, når den er en enhed her) og porten i den anden ende, med **Åbn kortet** ved siden af. På kortet viser enhedens skuffe det samme under **Forbundet til**, og forbindelsens skuffe siger, at den blev lært fra switchens forwardingtabel. Parent-Child-visningen tegner enheden under dens switch. En forbindelse, du har tegnet i hånden under **Enhedslinks** for det samme par, smelter sammen med den lærte i stedet for at fordoble den: den lærte port erstatter en fejlskrevet, og en forælder, du har sat på den håndtegnede forbindelse, bevares.

![Parent-Child-topologivisning, der tegner en kasse kun med ping under dens switch via en lært forbindelse](/docs/static/images/NetworkTopologyLearnedLink.png)

![Forbindelsens skuffe forklarer, at switchen lærte enhedens MAC-adresse på port Gi0/4](/docs/static/images/NetworkTopologyLearnedLinkDrawer.png)

![Kortet Connected to på en enheds oversigtsside nævner switchen, porten og VLAN'et](/docs/static/images/NetworkDeviceConnectedToCard.png)

## Bedste praksis

- **Registrér alt, tilføj loginoplysninger, hvor du kan.** En enhed uden SNMP-loginoplysninger har stadig en status, en lokation og en plads på kortet, så udelad intet, mens du leder efter en community string.
- **Sæt overvågningsstandarder på dine lokationer.** En standardsonde og en standardloginprofil pr. lokation betyder, at en ny enhed kan tilføjes alene med sin adresse, og at et skift af loginoplysninger for en hel lokation er én redigering.
- **Foretræk loginprofiler frem for loginoplysninger pr. enhed, og SNMPv3 frem for v2c.** At skifte en community string rører så én profil i stedet for hundredvis af enheder, og v3 tilføjer godkendelse og kryptering.
- **Find, og importér så.** En discovery-scanning er hurtigere og mindre fejlbehæftet end at tilføje enheder i hånden, og alt, den finder, polles fra det øjeblik, det importeres.
- **Skriv en flådes advarsler ned som en politik.** En politik dækker de enheder, du er ved at finde, såvel som dem, du har; monitorer bygget i hånden dækker kun dem, du havde.
- **Registrér enheder med den adresse, de sender traps fra**, eller angiv den adresse under **Andre adresser**: traps matches på kilde-IP.
- **Hold interface-walk slået til for switches og routere, og slå Collect Connected Endpoints til på hver lokations switches og router.** Interface-walket driver interfaceadvarsler, udnyttelse og kortet; endepunkt-walkene placerer hver enhed kun med ping på den port, den er sat i.
- **Reservér tilsidesættelsen med bundet monitor til udstyr, som ingen sonde kan nå.** Den slår polling fra, og med den interfaces, inventar og enhedens egne metrikker.

## Fejlfinding

:::details En enhed bliver ved med at stå som Afventer
En enhed viser **Afventer**, så længe intet har rapporteret om den endnu. Læs tilføjelsen ved siden af statussen:

- **Forespørgsler slået fra**: slå **Polling Enabled** til igen. Intet poller enheden, før du gør det.
- **Ingen sonde**: tildel en sonde. Intet poller enheden, før du gør det.
- **Ingen monitor**: enheden er på [tilsidesættelsen med bundet monitor](#tilsidesættelsen-med-bundet-monitor) uden noget bundet. Bind en monitor, eller brug **Switch to Probe Polling** for at få dens sonde til at pinge den.
- Ingen tilføjelse overhovedet: enheden har en sonde og venter på sin første polling. På en stor flåde deler en sonde et begrænset antal enheder ud pr. cyklus, så den første polling kan tage længere tid end enhedens interval.

En enhed, der kun pinges, bliver også i Afventer, når dens sonde ikke kan sende ping, og enheden heller ikke svarer på TCP-port `80`. Sondens side siger under **Selvtjek**, om den kan, og hvorfor ikke.

Hvis en enhed kun med ping bliver ved med at stå som Afventer i timevis, mens enheder med loginoplysninger på den samme sonde er fine, så tjek sondens version. En sonde fra før polling med ping først kan ikke pinge en enhed, og at give den en enhed uden loginoplysninger ville få den til at walke med et standard-community og rapportere en sund enhed som Down. Derfor holder serveren enheder kun med ping tilbage fra en gammel sonde og logger én advarsel pr. batch, der nævner sonden, og hvor mange enheder den holdt tilbage. De enheder bliver ved med at stå som Afventer, synligt ventende og aldrig fejlagtigt Down, indtil sonden opgraderes; så rapporterer de ved næste cyklus uden at skulle gøre andet.
:::

:::details En enhed er Up, men markeret med "SNMP failing"
Enheden svarer på ping, og dens SNMP-walk gør ikke. I rækkefølge efter sandsynlighed:

- Loginoplysningerne er forkerte eller blev skiftet. Tjek [kæden af loginoplysninger](#snmp-loginoplysninger-og-loginprofiler): enhedens egne loginoplysninger vinder over dens profil, som vinder over dens lokations.
- SNMP er ikke aktiveret på enheden, eller agenten er stoppet.
- En ACL eller firewall blokerer UDP 161 fra sonden.
- For v3 matcher brugernavnet, godkendelsesprotokollen eller -nøglen, privatlivsprotokollen eller -nøglen eller sikkerhedsniveauet ikke enheden.

Enheden beholder imens sine seneste interfaces og sit seneste inventar: de er frosset, ikke ryddet, hvilket præcis er det, markeringen fortæller dig.
:::

:::details Kolonnen Interfaces viser "No SNMP"
Enheden blev pollet, og der blev ikke forsøgt noget walk, fordi der ikke blev fundet brugbare loginoplysninger nogen steder i dens kæde. Tilføj loginoplysninger på enheden, peg den på en loginprofil, eller sæt en standardprofil på dens lokation. Det er en normal tilstand for en telefon, et kamera eller en PDU: ikke hver enhed behøver at blive walket.
:::

:::details Interfaces vises ikke på en enhed med loginoplysninger
- Tjek, at **Walk Interfaces** er slået til i enhedens pollingindstillinger.
- Tjek skabelonvariablen `{{interfaceWalkFailure}}` og monitorens logs: enheden begrænser måske IF-MIB-undertræet for dine loginoplysninger.
:::

:::details En enhed kun med ping er ikke knyttet til sin switch
Kortet tegner en enhed kun med pings kabel ud fra dens switchs forwardingtabel, og det kræver, at tre ting passer sammen:

- Switchen indsamler endepunkter: **Collect Connected Endpoints** slået til i dens pollingindstillinger, med loginoplysninger, der lader walket lykkes. Enhedens oversigt viser et kort **Forbundet til**, så snart en switch har lært den.
- Enhedens MAC er kendt: dens **MAC-adresse** er sat, eller en router på lokationen indsamler endepunkter, og enhedens værtsnavn er den adresse, som routerens ARP-tabel binder. En enhed, der er registreret efter DNS-navn uden MAC, kan ikke matches, så skriv MAC'en ind.
- Samme lokation: en adresse matches kun med en enhed i samme lokation som den switch, der lærte den. En enhed uden lokation matches kun efter adresse, når switchen heller ingen lokation har; hvis switchen er i en lokation, så sæt enheden i den samme. En MAC matcher uanset lokationen.

Enhedens panel på kortet viser, hvad af dette der mangler. På et Meraki-netværk træder Merakis klientliste i stedet for de to første: Tjek, at switchen er en netværksenhed her, på samme lokation, og regn med to timer, før en ny enhed dukker op.

Hvis enheden står bag en ikke-administreret switch eller en hub, lærer den administrerede switch hver MAC bag den på én port, og det er den port, kortet tegner: den fysiske sandhed, som den administrerede switch ser den.
:::

:::details Kun nogle af de fundne enheder blev importeret
En import fra **Gennemgå resultater** besvarer det i sit sidste trin: hver vært, den ikke importerede, og hver enhed, den importerede uden dens monitor, står under årsagen, og et nyt forsøg prøver kun de mislykkede værter igen. For at se den senere skal du klikke på **Gennemgå resultater** på scanningen og derefter på **Se resultater**.

For en auto-importregel besvarer kørselsrapporten det, i den dialog, der åbner, når en kørsel er færdig, ikke i en log. En kørsel, der stoppede ved sin batchgrænse, siger det og nævner, hvad der er tilbage: tryk på **Kør regel** igen, og den fortsætter, hvor den stoppede. En kørsel, der blev færdig, men gjorde krav på færre værter, end du forventede, siger, hvor resten blev af: nedlagt veto af en undtagelsesregel, allerede registreret på den adresse eller ikke matchet af reglens kriterier.

Når enhederne alle er der, men monitorerne ikke er: enheder og monitorer er adskilt arbejde, så en regel, der fik sin monitorskabelon, efter dens enheder blev importeret, rapporterer ingen importerede enheder og kun oprettede monitorer. Det er reglen, der udfører præcis det arbejde, der var tilbage, ikke en mislykket import; se [Importér automatisk med auto-importregler](#importér-automatisk-med-auto-importregler).
:::

:::details En SNMP-tabel viser ingen rækker
- Enheden returnerede intet under de kolonne-OID'er. Walk en af dem fra sondens netværk (`snmpwalk -v2c -c <community> <device> <column OID>`): en kolonne, som enheden ikke implementerer, har ingen rækker.
- Den SNMP-visning, dine loginoplysninger bruger, omfatter måske ikke det undertræ; en begrænset v3-bruger ser ofte kun systemgruppen og IF-MIB.
- Sophos' tunnelstatus kræver SFOS v20 eller nyere; Cambiums klientantal viser 0 før firmware 6.5.3.
- En Wi-Fi-tabel forbliver tom, indtil SNMP er slået til der, hvor producenten sætter det (se [Understøttede Wi-Fi-producenter](#understøttede-wi-fi-producenter)); Juniper Mist-access points og Aruba Centrals AOS 10-access points svarer slet ikke på SNMP.
- En tabel, der står under **Waiting for the first walk**, er endnu ikke walket; den dukker op efter enhedens næste vellykkede SNMP-polling.
:::

:::details Kortet Transceivere vises ikke
- Enheden rapporterer ingen optik, eller ingen, den eksponerer via SNMP. Walk ENTITY-SENSOR-MIB fra sondens netværk (`snmpwalk -v2c -c <community> <device> 1.3.6.1.2.1.99.1.1.1.1`): ingen rækker betyder, at agenten ikke rapporterer sensorer på den måde.
- **Walk Interfaces** er slået fra i enhedens pollingindstillinger: transceivere læses med interface-walket og matches til de porte, det finder.
- Den SNMP-visning, dine loginoplysninger bruger, omfatter måske ikke ENTITY-MIB eller producentens transceivertabel; en begrænset v3-bruger ser ofte kun systemgruppen og IF-MIB.
- En Cambium cnMatrix-switch rapporterer sine transceivere fra firmware 4.5.
:::

:::details Traps ankommer ikke
- Publicér og tillad UDP 162 hele vejen til sonden, eller porten i `PROBE_SNMP_TRAP_RECEIVER_PORT`.
- Tjek, at enhedens værtsnavn, eller en af dens **Andre adresser**, er den adresse, den sender traps fra: det er sådan, traps matches til enheder.
- Tjek sondens side og logs for bind-fejl: porten er i brug, eller der mangler rettigheder til en port under 1024.
:::

:::details SNMPv3-traps afvises
- Åbn **Monitorer → Indstillinger → Sonder**, og vælg sonden: Dens kort **SNMP-traps** viser hver afvist kilde med årsag og det, der skal ændres.
- SNMPv3-brugeren skal høre til en enhed, der er tildelt den sonde: dens egne loginoplysninger, dens loginprofil eller dens lokations standard. En bruger på en enhed, der er tildelt en anden sonde, tæller ikke.
- En inform kræver desuden sondens engine-ID, som vises på samme kort. En enhed, der har fået et forkert, står som afsender til et andet engine-ID.
- På en global sonde er der intet sådant kort: hver enheds sider **Oversigt** og **Protokoller** viser de afvisninger, der kom fra den, også for en enhed, der er tilføjet med sit DNS-navn.
- Efter en ændring tager sonden de nye brugere i brug inden for et minut.
:::

:::details Test SNMP fra sondens netværk
Før du tilføjer loginoplysninger til en enhed, så test dem med kommandolinjeværktøjerne fra sondens eget netværk:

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

Et svar med enhedens beskrivelse betyder, at sonden kan walke den med de loginoplysninger.

Når enheden er tilføjet, kører dens side **SNMP-walk** den test for dig fra sonden, med de loginoplysninger, OneUptime har gemt til den, og viser alt, hvad enheden svarer på: se [Find OID'er med en SNMP-walk](#find-oider-med-en-snmp-walk).
:::

## Næste trin

:::cards
- [Netværkslokationer](/docs/monitor/network-sites): Grupper enheder i steder, og opsummer deres tilstand op gennem træet.
- [Netværkstrafik](/docs/monitor/network-traffic): Se, hvem der taler med hvem, ud fra dine enheders flowposter.
- [Netværksbegivenheder](/docs/monitor/network-events): Se, hvad dine enheder rapporterer i deres syslog, og få advarsler om det.
- [Vejledninger pr. netværksleverandør](/docs/monitor/network-vendor-guides): Sophos, Extreme og Cambium, fra start til slut.
- [Pakkeopsamling](/docs/probe/packet-capture): Opsaml pakker på en enheds sonde til Wireshark.
:::
