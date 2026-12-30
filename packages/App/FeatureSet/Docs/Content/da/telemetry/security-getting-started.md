# Kom godt i gang med sikkerhed

OneUptime finder trusler i data, du allerede har - dine logs, de sikkerhedsværktøjer, du bruger, og alt, hvad du sender det -, samler fundene i sager og reagerer med playbooks. To klik sætter det op, og der er intet at installere.

:::cards
- [Sæt det op](#sæt-det-op): Slå det til, som de fleste teams har brug for, og se et testangreb åbne en sag.
- [Sådan virker det](#sådan-virker-det): Kilder, detektioner, sager og playbooks, og hvad hver af dem gør.
- [Dine logs](#find-sikkerhedshændelser-i-dine-logs): De sikkerhedshændelser, der allerede ligger i de logs, du sender til OneUptime.
- [Dit SIEM](#send-det-oneuptime-finder-til-dit-siem): Send det, OneUptime finder, til Google SecOps.
:::

## Før du begynder

Det kræver rollen Projektejer, Projektadministrator eller Sikkerhedsadministrator at sætte sikkerhed op. Rollerne Sikkerhedsmedlem og Sikkerhedsseer læser det, der bliver fundet; se [Roller](/docs/permissions/reference#roller).

## Sæt det op

:::steps
### Slå det til, som de fleste teams har brug for

Åbn **Produkter → Sikkerhedshændelser**. Klik på **Slå anbefalet til** på **Oversigt**. Det slår tre ting til på én gang: **Find sikkerhedshændelser i dine logs**, de anbefalede detektionsregler og **Berig nye sager**, en playbook, der tjekker hver ny sag mod trusselsintelligens og efterlader en tjekliste til triage på den.

### Send et testangreb

Klik på **Send et testangreb**. Et dusin mislykkede logins fra én dokumentationsadresse går gennem den rigtige behandling: De gemmes, brute force-reglen fanger dem, og en sag åbnes. Ingen bliver tilkaldt, og intet SIEM modtager dem. Disse hændelser hører kun til testen: Dine andre regler, feeds med trusselsintelligens og monitorer tæller dem ikke, og **Kør på tidligere hændelser** udelader dem.

### Åbn sagen

Klik på **Åbn sagen**. Sådan ser et rigtigt fund ud: hændelserne bag det, adressen, det handler om, og hvad **Berig nye sager** fandt. Luk den som en test, når du er færdig.
:::

Derefter åbner **Oversigt** på det, der kræver nogen, under **Kræver opmærksomhed**: dine åbne sager, dem ingen har taget, og de playbook-trin, der venter på en godkendelse. Når der ikke er nogen, står der **Alt er roligt**.

## Sådan virker det

```mermaid title="Fra dine data til en sag"
flowchart LR
    sources["Kilder: dine<br/>logs og dine<br/>sikkerhedsværktøjer"] --> rules["Detektioner:<br/>regler og<br/>trusselsintelligens"]
    rules --> cases["Sikkerheds-<br/>sager"]
    cases --> playbooks["Playbooks"]
    rules --> siem["Dit SIEM"]
```

| Del | Hvor | Hvad den gør |
| --- | --- | --- |
| **Kilder** | **Forbindelser** | Dine logs, de sikkerhedsprodukter, OneUptime henter fra, og alt, hvad du sender |
| **Detektioner** | **Detektioner** | Sigma-regler og feeds med trusselsintelligens, der leder efter trusler i hver hændelse |
| **Sikkerhedssager** | **Sikkerhedssager** | Det, der blev fundet, grupperet efter den bruger, vært eller adresse, det handler om |
| **Playbooks** | **Playbooks** | Trin, der kører på nye sager: beriger dem, giver besked, åbner en hændelse eller inddæmmer |

Øverst på **Oversigt**, under det, der kræver nogen, viser hver del sine tal: kilderne og deres hændelser fra de seneste 24 timer, de regler, der er slået til, de åbne sager og de playbooks, der reagerer. En del, der ikke er sat op, siger det og åbner siden, hvor du sætter den op.

Under dem nævner **Oversigt** hver anbefalet regel, som dit projekt endnu ikke har, med det, den fanger, og **Slå til**, som tilføjer den, som regelbiblioteket gør. En regel, der bliver anbefalet senere, vises også der. I et projekt, hvor alle andre anbefalede regler var slået til, slog opgraderingen **Sensitive file served** til, og **Oversigt** siger det i en måned, med **Slå fra**.

## Find sikkerhedshændelser i dine logs

Kortet **Dine logs**, øverst på **Forbindelser**, kræver ingen installation. Med **Find sikkerhedshændelser i dine logs** slået til læser OneUptime projektets nye logs hvert minut og gør de linjer, det genkender, til sikkerhedshændelser:

| Logs | Hvad der bliver en sikkerhedshændelse |
| --- | --- |
| SSH-logins | Mislykkede og vellykkede SSH-logins fra en servers auth-log, journal eller syslog |
| sudo | Kommandoer kørt som en anden bruger, forkerte sudo-adgangskoder og personer, der ikke må bruge sudo |
| Windows-hændelser | Logins, nye processer, ændrede konti og grupper, installerede tjenester og ryddede logs fra Windows, Sysmon og Microsoft Defender |
| AWS CloudTrail | Logins til konsollen, ændringer i dine AWS-konti og kald, som AWS afviste |
| Google Cloud-auditlogs | Ændringer i dine Google Cloud-projekter, kald, som Google afviste, og logins i Google Workspace, der deles med Google Cloud |
| Azure-aktivitetslogs og Entra ID-logs | Ændringer i dine Azure-abonnementer, advarsler fra Defender for Cloud samt logins og mappeændringer i Microsoft Entra ID |
| Azure Key Vault-, Storage- og SQL-logs | Læste og ændrede hemmeligheder i Key Vault, lageranmodninger, der er afvist, er anonyme eller ændrer data med en SAS, samt logins, afvisninger og ændrede tilladelser i Azure SQL |
| OpenStack-auditspor | Mislykkede logins, rolletildelinger og ændringer i Keystone, hvad auditfilteret så af hvert API, sikkerhedsgrupper åbnet mod hele verden og billeder gjort offentlige |
| CEF | Trusler, blokerede forbindelser og logins fra firewalls, IDS, WAF'er og andre sikkerhedsprodukter, der sender Common Event Format |
| LEEF | Det samme fra produkter, der sender Log Event Extended Format, som mange gør til IBM QRadar |
| Palo Alto Networks | Trusler, blokerede forbindelser, GlobalProtect- og administratorlogins samt konfigurationsændringer fra PAN-OS' egen syslog |
| Fortinet FortiGate | IPS- og antivirusfund, afvist trafik, VPN- og administratorlogins samt konfigurationsændringer fra FortiGates egen syslog |
| Cisco ASA | Afviste forbindelser, fund fra trusselsregistrering og IPS, VPN- og administratorlogins samt kommandoer fra Cisco ASA og Firepower Threat Defense |
| Kubernetes-auditlogs | Ændringer i klyngen, shells åbnet i pods, læste secrets og afviste anmodninger |
| Webangreb | Anmodninger i en webservers eller HAProxys adgangslog, der forsøger SQL-injektion, path traversal eller Log4Shell, anmodninger om følsomme filer såsom `/.env` eller `/.git/config`, som dit websted afviste eller ikke har, og en fil med hemmeligheder, som dit websted leverede |

Dine logs forbliver, som de er. Kun de linjer, der betyder noget for sikkerheden, bliver til hændelser: aldrig hver side, en webserver har leveret, eller hver læsning af et API.

En fil med hemmeligheder, som dit websted leverede, såsom `/.env`, er et læk, og regelbibliotekets regel **Sensitive file served** åbner en sag med alvorligheden Kritisk om den. En single-page-apps egen side for en sti, den ikke har, er aldrig et læk. Se [En følsom fil leveret af dit websted](/docs/telemetry/security-events#en-følsom-fil-leveret-af-dit-websted).

En trussel, som et sikkerhedsprodukt skriver i dine logs, for eksempel et CEF- eller LEEF-fund eller et IPS-fund fra en FortiGate, åbner en sag, som et forbundet produkts advarsel gør. **Åbn sager fra** på **Dine logs** angiver, fra hvilken alvorlighed: **Høj og højere**, medmindre du vælger en anden, eller **Aldrig**.

En AWS-konto, et Google Cloud-projekt eller et Azure-abonnement, der er forbundet under **Cloud**, behøver ingen logpipeline: Slå **Cloud-auditlogs** til under **Dine OneUptime-data** på **Forbindelser**, så læses dets auditlog sammen med kontoen. Se [Læs auditlogs fra dine cloudkonti](/docs/telemetry/security-events#læs-auditlogs-fra-dine-cloudkonti).

## Send det, OneUptime finder, til dit SIEM

Arbejder dit team allerede i et SIEM, sender OneUptime også sine fund dertil. Klik på **Tilføj destination** under **Forbindelser → Send til dit SIEM**, udfyld region, instans og servicekontonøgle for dit Google SecOps, og klik på **Send en testhændelse**, før du gemmer. Se [Send sikkerhedshændelser til Google SecOps](/docs/integrations/google-secops#send-sikkerhedshændelser-til-google-secops).

## Fejlfinding

:::details Turn on recommended er nedtonet
Din rolle må ikke tilføje detektionsregler, playbooks eller logkilden. Spørg en Projektejer, en Projektadministrator eller en Sikkerhedsadministrator, eller få dem til at give dig rollen Sikkerhedsadministrator.
:::

:::details Turn on recommended kunne ikke slå alt til
Kortet nævner alt, det ikke kunne slå til, og hvorfor: din rolle, din plan eller en fejl hos OneUptime. Alt andet er slået til. Ret det, kortet nævner, og klik derefter på **Prøv igen**: kun det, der stadig mangler, slås til, og intet tilføjes to gange.
:::

:::details Testangrebet åbnede ingen sag
Sagen åbnes som regel, før knappen svarer; når reglen stadig er ved at indhente, siger den det, og sagen åbnes inden for et minut. Se under **Sikkerhedssager** igen, og tjek under **Detektioner**, at brute force-reglen er slået til.
:::

:::details Der kommer ingen sikkerhedshændelse fra mine logs
Tjek, at **Find sikkerhedshændelser i dine logs** er slået til, og at kortet **Dine logs** viser, hvornår der sidst blev tjekket. Kun de slags linjer, der står i tabellen ovenfor, bliver til hændelser: En server, der ikke sender SSH-, sudo-, Windows-, audit-, CEF-, LEEF-, firewall- eller adgangslogs, har intet at finde. Indsæt en af dens linjer i **Tjek en loglinje** på **Dine logs** for at se, om OneUptime læser den.
:::

:::details Oversigt siger, at den seneste sikkerhedshændelse kom for dage siden
Intet har nået Security siden da. Åbn **Forbindelser**, og tjek, at **Dine logs** og hver forbindelse stadig er slået til, og hvornår hver sidst har tjekket.
:::

:::details Kortet, der slår Security til, er væk
Nogen har lagt det væk med **Skjul**. Så længe intet overvåges for trusler endnu, tilbyder **Oversigt** **Sæt Security op**, som henter det tilbage.
:::

## Næste trin

:::cards
- [Sikkerhedsbegivenheder (SIEM)](/docs/telemetry/security-events): Send hændelser, søg i dem, og skriv detektionsregler.
- [Sikkerhedssager og playbooks (SOAR)](/docs/telemetry/security-cases): Behandl sagerne, og reager med playbooks.
- [Trusselsintelligens (STIX/TAXII)](/docs/telemetry/threat-intelligence): Sammenhold dine hændelser med kendte ondsindede indikatorer.
- [Google SecOps](/docs/integrations/google-secops): Hent detektioner fra Google SecOps ind, og send det, OneUptime finder, derud.
:::
