# Ping-monitor

En ping-monitor tjekker, at en vært svarer på ping (ICMP-ekkoanmodninger), og måler rundturstiden, pakketabet og jitteren. Brug den til servere, routere, firewalls og andre enheder, du når via værtsnavn eller IP-adresse.

:::cards
- [Opret monitoren](#opret-en-ping-monitor): Seks trin i dashboardet.
- [Konfigurationsmuligheder](#konfigurationsmuligheder): Værten, timeout og genforsøg.
- [Overvågningskriterier](#overvågningskriterier): Tilgængelighed, latens, pakketab og jitter.
- [Fejlfinding](#fejlfinding): Når værten kører, men monitoren siger offline.
:::

## Sådan virker det

Ved hvert tjek sender en sonde fem ekkoanmodninger til værten med et femtedels sekunds mellemrum. Kommer der mindst ét svar tilbage, er værten online, og sonden registrerer den gennemsnitlige rundturstid som svartid sammen med pakketabet, jitteren og det hurtigste og langsomste svar. Kommer der intet svar tilbage, prøver sonden igen, op til det antal genforsøg, du tillader. Derefter kører OneUptime resultatet gennem monitorens kriterier.

```mermaid title="Ét tjek af en vært"
flowchart TB
    send["Send 5 ekkoanmodninger"] --> reply{"Noget svar?"}
    reply -->|"Ja"| measure["Registrér rundturstid,<br/>pakketab og jitter"]
    reply -->|"Nej, genforsøg tilbage"| send
    reply -->|"Nej, ingen genforsøg tilbage"| trace["Spor netværksstien"]
    measure --> criteria["Tjek kriterierne"]
    trace --> criteria
```

Når et tjek fejler, sporer sonden også ruten til værten og slår dens navn op og vedhæfter det, den fandt, til resultatet som **Netværkssti på fejltidspunktet**, så du kan se, hvor ruten brød sammen.

> [!NOTE]
> Nogle hostingudbydere blokerer ICMP på de maskiner, en sonde kører på. En sonde, der slet ikke kan sende ping, opretter i stedet forbindelse til TCP-port `80` på værten. En vært, der accepterer eller afviser forbindelsen, er online, og en, der holder op med at svare dér, er offline. Pakketab og jitter måles så ikke.

En sonde, der har mistet sin egen netværksforbindelse, rapporterer intet resultat, så den kan ikke markere din vært som offline.

## Før du starter

- **En rolle, der kan oprette monitorer**: Projektejer, Projektadministrator, Projektmedlem, Monitoradministrator eller Monitormedlem eller en brugerdefineret rolle med tilladelsen Create Monitor.
- **En sonde, der kan nå værten**, med ICMP tilladt på vejen. Dit projekts standardsonder vælges for hver ny monitor. Står der en firewall foran værten, så tillad ICMP-ekkoanmodninger fra [OneUptime Clouds sonde-IP-adresser](/docs/configuration/ip-addresses). En vært på et privat netværk har brug for en [brugerdefineret sonde](/docs/probe/custom-probe) i det netværk.

## Opret en ping-monitor

:::steps
### Start en ny monitor

Gå til **Monitorer**, og klik på **Opret monitor**. Vælg **Ping** under **Monitortype**.

### Angiv værten

Angiv under **Værtsnavn eller IP-adresse** det værtsnavn eller den IPv4- eller IPv6-adresse, der skal pinges, som `example.com` eller `192.168.1.1`. Angiv kun værten, uden `http://` og uden port.

### Navngiv den

**Navn** udfyldes ud fra det, du angav, som `example.com`. Behold det, eller angiv dit eget, som `Core router`, og klik så på **Næste**.

### Test den

Klik på **Test monitor**: testen starter på en sonde, der tjekker monitoren. Vælg en anden under **Vælg sonde**, hvis du vil, og klik så på **Kør test**. **Monitortestresultat** viser de rundturstider og det pakketab, sonden så. Det fortæller også, hvilket kriterium svaret opfylder, og hvad der ville følge: status, hændelsen eller advarslen, og hvem der får besked.

### Gennemgå kriterierne

**Kriterier** starter med [standardkriterierne](#standardkriterier): offline, når værten ikke svarer, online, når den gør. Ret dem efter behov, og klik så på **Næste**.

### Vælg sonder, og opret

Behold eller ret **Sonder** og **Overvågningsinterval** (det starter på **Hvert 5. minut**), og klik så på **Opret monitor**. Monitorens side åbner.
:::

## Konfigurationsmuligheder

| Felt | Standard | Hvad du angiver |
| --- | --- | --- |
| **Værtsnavn eller IP-adresse** | Ingen | Værten, der skal pinges, som `example.com`, `192.168.1.1` eller `2001:db8::1`. Et værtsnavn slås op ved hvert tjek, så monitoren følger DNS-ændringer. |
| **Anmodningstimeout (sekunder)** (under **Flere felter**) | `5` | Hvor længe der ventes på et svar ved hvert forsøg efter dets sidste ekkoanmodning. Maksimum er 60 sekunder. |
| **Genforsøg ved fejl** (under **Flere felter**) | Sondens standard, som regel `3` | Hvor mange gange et mislykket forsøg gentages. Maksimum er 3. |

**Genforsøg ved fejl** tæller genforsøg _efter_ det første forsøg, så `0` kører tjekket én gang og `2` op til tre gange. Står feltet tomt, bruges sondens standard: 3, medmindre sondens `PROBE_MONITOR_RETRY_LIMIT` siger andet. Hver fejl forsøges igen, timeouts medregnet, med en pause på et sekund mellem forsøgene. Et vellykket tjek, hvis svar tog længere end 10 sekunder, tjekkes også igen.

For at overvåge en fast IP-adresse og aldrig et værtsnavn kan du i stedet bruge en [IP-monitor](/docs/monitor/ip-monitor). Den kører det samme tjek.

## Overvågningskriterier

Kriterier afgør, hvornår værten tæller som online, forringet eller offline, og om det erklærer en hændelse eller opretter en advarsel. Hvert kriterium tjekker et eller flere filtre:

| Filter | Betingelser | Hvad det tjekker |
| --- | --- | --- |
| **Er online** | **Sand**, **Falsk** | Om mindst én ekkoanmodning fik svar. |
| **Svartid (i ms)** | **Større end**, **Mindre end**, **Større end eller lig med**, **Mindre end eller lig med** | Svarenes gennemsnitlige rundturstid. |
| **Pakketab (i %)** | **Større end**, **Mindre end**, **Større end eller lig med**, **Mindre end eller lig med** | Andelen af de fem ekkoanmodninger, der ikke fik svar. |
| **Jitter (i ms)** | **Større end**, **Mindre end**, **Større end eller lig med**, **Mindre end eller lig med** | Standardafvigelsen af rundturstiderne over pakkerne i ét tjek. |
| **Timeout for anmodning** | **Sand**, **Falsk** | Om pingen fik timeout ved hvert forsøg. Det omfatter også en vært, der meldes utilgængelig, men ikke et ping, som sonden ikke kunne sende. |

Med to eller flere filtre afgør **Matchbetingelse**, om **Alle** skal matche, eller om **Enhver** enkelt er nok. Et kriteriums **Handlinger** afgør, hvad det gør: ændrer monitorstatus, opretter en advarsel, erklærer en hændelse eller flere af dem.

### Standardkriterier

En ny ping-monitor starter med to kriterier:

- **Offline** — værten svarer ikke på nogen af ekkoanmodningerne eller kan slet ikke nås efter alle genforsøg. Monitoren markeres som **Offline**, og der oprettes en hændelse med navnet "_monitornavn_ er offline". Hændelsen løser sig selv, når værten svarer igen.
- **Oppe** — værten svarer. Monitoren markeres som **I drift**.

Kriterier tjekkes fra top til bund, og det første, der matcher, afgør, hvad der sker. Når intet matcher, viser monitoren sin standardstatus: **I drift**, medmindre du vælger en anden under **Flere felter** under kriterierne.

En vært, der ikke svarer på nogen af ekkoanmodningerne, har et pakketab på 100 %, så et kriterium for **Pakketab (i %)** matcher den også. Sæt det under kriteriet for **Er online**, så værten markeres som offline og ikke kun som forringet. Står det over, tjekker OneUptime alligevel kriteriet for **Er online** først, når der ikke kommer noget svar tilbage.

### Evaluering over en periode

**Evaluér disse kriterier over en periode** er et afkrydsningsfelt under et filter, der tilbydes for **Er online**, **Svartid (i ms)**, **Pakketab (i %)**, **Jitter (i ms)** og **Timeout for anmodning**. Slå det til for at bedømme et vindue af tidligere tjek i stedet for kun det seneste: vælg en aggregering under **Evaluér** og et vindue fra 2 minutter til 24 timer under **For de seneste**.

| Aggregering | Matcher, når |
| --- | --- |
| **Gennemsnit**, **Sum**, **Maksimumværdi**, **Minimumværdi**, **Percentil** | Den værdi over vinduet opfylder betingelsen, for eksempel p95-svartiden. Kun numeriske filtre. |
| **Alle værdier** | Hvert tjek i vinduet opfylder betingelsen. |
| **Vilkårlig værdi** | Mindst ét tjek i vinduet opfylder betingelsen. |
| **Antal**, **Procentdel**, **Statusskift** | Hvor mange kontroller der opfyldte betingelsen, deres andel, eller hvor ofte de skiftede mellem at opfylde den og ikke at opfylde den, sammenlignes med tallet, der er angivet nedenunder. |
| **Forrige kontrol** | Denne kontrol sammenlignet med sondens forrige kontrol, som angivet under **Ændring fra den forrige kontrol**: fx en svartid, der ligger mere end 50 % over den. Et filter, der er sandt eller falsk, matcher ved den kontrol, der begyndte at opfylde betingelsen. |

**Alle værdier** matcher først, når vinduet virkelig er dækket af data. En monitor, der lige er oprettet, eller en, hvis tjek ikke længere er blevet registreret, har ikke nok historik til at sige noget om de seneste N minutter, så kriteriet venter i stedet for at matche på den ene måling, det har. **Vilkårlig værdi** er indstillingen for "sig det med det samme, når et enkelt tjek overskrider grænsen" og udløses stadig med det samme.

**Timeout for anmodning** er ikke et tal, OneUptime registrerer. OneUptime registrerer derfor, om filteret passede ved hvert tjek, og bedømmer vinduet ud fra den registrering med **Alle værdier** eller **Vilkårlig værdi**. Eller OneUptime tæller den med **Antal**, **Procentdel** eller **Statusskift**. Med **Forrige kontrol** matcher filteret ved den kontrol, hvor det begyndte at matche.

Gør vinduet længere end overvågningsintervallet, så det rummer flere tjek: en monitor, der tjekkes hvert 5. minut, har kun ét tjek i et vindue på 5 minutter.

**Hvis ingen data** afgør, hvad der sker, så længe vinduet ikke kan bære kriteriet:

| Mulighed | Hvad der sker | Brug den til |
| --- | --- | --- |
| **Ignore** (standard) | Kriteriet matcher ikke. | Almindelige tærskeladvarsler. |
| **Trigger** | De manglende data tæller som problemet. | Tjek, hvor stilhed i sig selv er en fejl. |
| **Treat As Zero** | Vinduet sammenlignes som et enkelt nul. | Tællere, hvor ingen hændelser virkelig betyder nul. |

### Eksempelkriterier

| Mål | Filter | Betingelse | Værdi |
| --- | --- | --- | --- |
| Offline, når værten ikke kan nås | **Er online** | **Falsk** | — |
| Advar, når latensen er høj | **Svartid (i ms)** | **Større end** | `200` |
| Markér værten som forringet på en forbindelse med tab | **Pakketab (i %)** | **Større end** | `20` |
| Advar ved en ustabil forbindelse | **Jitter (i ms)** | **Større end** | `30` |

For kun at advare, når latensen forbliver høj, slår du **Evaluér disse kriterier over en periode** til for svartidsfilteret og vælger **Alle værdier** over **5** minutter.

## Fejlfinding

:::details Værten kører, men monitoren siger offline
Værten, eller en firewall foran den, svarer ikke på ICMP-ekkoanmodninger fra sonden. Mange servere og cloudnetværk dropper ping som standard. Tillad ICMP-ekkoanmodninger fra sonderne, eller overvåg i stedet en tjeneste på værten med en [port-monitor](/docs/monitor/port-monitor). **Netværkssti på fejltidspunktet** på det mislykkede tjek viser, hvor langt ruten nåede.

Hvis tjekkets resultat viser **Tjekket med**, kunne sonden ikke sende ping og oprettede i stedet forbindelse til TCP-port `80`. En vært, der har svaret dér før og nu er tavs, står som offline. Kør monitoren på en sonde, der kan sende ping.
:::

:::details Ingen sonde kan tjekke denne monitor
Ingen af dens sonder kan sende ping, og værten svarer heller ikke på TCP-port `80`, så intet siger, om den er oppe. Monitorens status forbliver den senest registrerede, og efter 15 minutter får dens ejere besked. Sondens side siger under **Selvtjek**, hvorfor den ikke kan sende ping. Kør monitoren på en sonde, der kan, eller giv denne dens ping tilbage: se [hvad en sonde skal bruge for at sende ping](/docs/probe/custom-probe#hvad-en-sonde-skal-bruge-for-at-pinge).
:::

:::details Tjekket fejler med "This probe could not resolve" for værten
Sondens DNS-server kender ikke værtsnavnet. Tjek navnet, eller angiv i stedet IP-adressen. Et navn, der kun slås op inde på dit netværk, har brug for en [brugerdefineret sonde](/docs/probe/custom-probe) der.
:::

:::details Pakketab og jitter er tomme
Hvis kun jitter er tom, svarede værten ikke på nogen af ekkoanmodningerne: pakketabet er 100 %, og uden svar er der ingen jitter.

Hvis begge er tomme, sendte sonden ingen ping. En sonde, der ikke kan sende ping, tjekker i stedet TCP-port `80`, som ikke måler nogen af dem. Kør monitoren på en sonde, der må sende ICMP.

Tjekkets resultat siger det under **Tjekket med** med sondens begrundelse. For at give en [brugerdefineret sonde](/docs/probe/custom-probe#hvad-en-sonde-skal-bruge-for-at-pinge) sine ping tilbage skal du give dens container `CAP_NET_RAW` eller sætte `net.ipv4.ping_group_range` og derefter genstarte den; hvor dens netværk blokerer ICMP, så tillad udgående ICMP fra den. Sondens side viser under **Selvtjek**, om den kan sende ping. En global sonde køres af den, der driver din OneUptime-server, ikke af dit projekt, så dens resultat giver ingen begrundelse: vælg en anden sonde under **Konfiguration → Sonder og interval**, f.eks. en brugerdefineret sonde, der kan sende ping.
:::

## Næste skridt

:::cards
- [IP-monitor](/docs/monitor/ip-monitor): Overvåg en fast IPv4- eller IPv6-adresse.
- [Port-monitor](/docs/monitor/port-monitor): Tjek en tjeneste på værten, ikke kun værten.
- [Brugerdefinerede sonder](/docs/probe/custom-probe): Ping værter på dit eget netværk.
- [Hændelser](/docs/incidents/index): Hvad der sker, efter at monitoren har erklæret en.
:::
