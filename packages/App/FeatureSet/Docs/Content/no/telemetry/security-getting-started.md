# Kom i gang med sikkerhet

OneUptime finner trusler i data du allerede har - loggene dine, sikkerhetsverktøyene du bruker og alt du sender det -, samler funnene i saker og svarer med playbooks. To klikk setter det opp, og det er ingenting å installere.

:::cards
- [Sett det opp](#sett-det-opp): Slå på det de fleste team trenger, og se et testangrep åpne en sak.
- [Slik fungerer det](#slik-fungerer-det): Kilder, deteksjoner, saker og playbooks, og hva hver av dem gjør.
- [Loggene dine](#finn-sikkerhetshendelser-i-loggene-dine): Sikkerhetshendelsene som allerede ligger i loggene du sender til OneUptime.
- [SIEM-et ditt](#send-det-oneuptime-finner-til-siem-et-ditt): Send det OneUptime finner til Google SecOps.
:::

## Før du begynner

Det kreves rollen Prosjekteier, Prosjektadministrator eller Sikkerhetsadministrator for å sette opp sikkerhet. Rollene Sikkerhetsmedlem og Sikkerhetsleser leser det som blir funnet; se [Roller](/docs/permissions/reference#roller).

## Sett det opp

:::steps
### Slå på det de fleste team trenger

Åpne **Produkter → Sikkerhetshendelser**. Klikk på **Slå på anbefalt** på **Oversikt**. Det slår på tre ting samtidig: **Finn sikkerhetshendelser i loggene dine**, de anbefalte deteksjonsreglene og **Berik nye saker**, en playbook som sjekker hver nye sak mot trusseletterretning og legger igjen en sjekkliste for triage på den.

### Send et testangrep

Klikk på **Send et testangrep**. Et dusin mislykkede pålogginger fra én dokumentasjonsadresse går gjennom den virkelige behandlingen: De lagres, brute force-regelen fanger dem, og en sak åpnes. Ingen blir varslet, og ingen SIEM mottar dem. Disse hendelsene hører bare til testen: De andre reglene dine, feeder med trusseletterretning og monitorer teller dem ikke, og **Kjør på tidligere hendelser** utelater dem.

### Åpne saken

Klikk på **Åpne saken**. Slik ser et ekte funn ut: hendelsene bak det, adressen det gjelder, og hva **Berik nye saker** fant. Lukk den som en test når du er ferdig.
:::

Deretter åpner **Oversikt** på det som trenger noen, under **Krever oppmerksomhet**: de åpne sakene dine, de ingen har tatt, og playbook-trinnene som venter på en godkjenning. Når det ikke er noen, står det **Alt er rolig**.

## Slik fungerer det

```mermaid title="Fra dataene dine til en sak"
flowchart LR
    sources["Kilder: loggene<br/>dine og sikkerhets-<br/>verktøyene dine"] --> rules["Deteksjoner:<br/>regler og<br/>trusseletterretning"]
    rules --> cases["Sikkerhets-<br/>saker"]
    cases --> playbooks["Playbooks"]
    rules --> siem["SIEM-et ditt"]
```

| Del | Hvor | Hva den gjør |
| --- | --- | --- |
| **Kilder** | **Tilkoblinger** | Loggene dine, sikkerhetsproduktene OneUptime henter fra, og alt du sender |
| **Deteksjoner** | **Deteksjoner** | Sigma-regler og feeder med trusseletterretning som ser etter trusler i hver hendelse |
| **Sikkerhetssaker** | **Sikkerhetssaker** | Det som ble funnet, gruppert etter brukeren, verten eller adressen det gjelder |
| **Playbooks** | **Playbooks** | Trinn som kjører på nye saker: beriker dem, varsler, åpner en hendelse eller demmer inn |

Øverst på **Oversikt**, under det som trenger noen, viser hver del tallene sine: kildene og hendelsene deres de siste 24 timene, reglene som er slått på, de åpne sakene og playbookene som svarer. En del som ikke er satt opp, sier det og åpner siden der du setter den opp.

Under dem nevner **Oversikt** hver anbefalt regel prosjektet ditt ikke har ennå, med hva den fanger opp, og **Slå på**, som legger den til slik regelbiblioteket gjør. En regel som blir anbefalt senere, vises der også. I et prosjekt der alle de andre anbefalte reglene var slått på, slo oppgraderingen på **Sensitive file served**, og **Oversikt** sier det i en måned, med **Slå av**.

## Finn sikkerhetshendelser i loggene dine

Kortet **Loggene dine**, øverst på **Tilkoblinger**, trenger ingen installasjon. Med **Finn sikkerhetshendelser i loggene dine** slått på leser OneUptime prosjektets nye logger hvert minutt og gjør linjene det kjenner igjen til sikkerhetshendelser:

| Logger | Hva som blir en sikkerhetshendelse |
| --- | --- |
| SSH-pålogginger | Mislykkede og vellykkede SSH-pålogginger fra en servers auth-logg, journal eller syslog |
| sudo | Kommandoer kjørt som en annen bruker, feil sudo-passord og personer som ikke får bruke sudo |
| Windows-hendelser | Pålogginger, nye prosesser, endrede kontoer og grupper, installerte tjenester og tømte logger fra Windows, Sysmon og Microsoft Defender |
| AWS CloudTrail | Pålogginger til konsollen, endringer i AWS-kontoene dine og kall som AWS avviste |
| Google Cloud-revisjonslogger | Endringer i Google Cloud-prosjektene dine, kall som Google avviste, og pålogginger i Google Workspace som deles med Google Cloud |
| Azure-aktivitetslogger og Entra ID-logger | Endringer i Azure-abonnementene dine, varsler fra Defender for Cloud, og pålogginger og katalogendringer i Microsoft Entra ID |
| Azure Key Vault-, Storage- og SQL-logger | Leste og endrede hemmeligheter i Key Vault, lagringsforespørsler som er avvist, er anonyme eller endrer data med en SAS, og pålogginger, avvisninger og tillatelsesendringer i Azure SQL |
| OpenStack-revisjonsspor | Mislykkede pålogginger, rolletildelinger og endringer i Keystone, hva revisjonsfilteret så av hvert API, sikkerhetsgrupper som er åpnet mot hele verden og images som er gjort offentlige |
| CEF | Trusler, blokkerte tilkoblinger og pålogginger fra brannmurer, IDS, WAF-er og andre sikkerhetsprodukter som sender Common Event Format |
| LEEF | Det samme fra produkter som sender Log Event Extended Format, slik mange gjør for IBM QRadar |
| Palo Alto Networks | Trusler, blokkerte tilkoblinger, GlobalProtect- og administratorpålogginger og konfigurasjonsendringer fra PAN-OS' egen syslog |
| Fortinet FortiGate | IPS- og antivirusfunn, avvist trafikk, VPN- og administratorpålogginger og konfigurasjonsendringer fra FortiGates egen syslog |
| Cisco ASA | Avviste tilkoblinger, funn fra trusseloppdagelse og IPS, VPN- og administratorpålogginger og kommandoer fra Cisco ASA og Firepower Threat Defense |
| Kubernetes-revisjonslogger | Endringer i klyngen, skall åpnet i pods, leste hemmeligheter og avviste forespørsler |
| Webangrep | Forespørsler i tilgangsloggen til en webserver eller HAProxy som prøver SQL-injeksjon, path traversal eller Log4Shell, forespørsler om sensitive filer, for eksempel `/.env` eller `/.git/config`, som nettstedet ditt avviste eller ikke har, og en fil med hemmeligheter som nettstedet ditt leverte |

Loggene dine forblir som de er. Bare linjene som betyr noe for sikkerheten, blir hendelser: aldri hver side en webserver har levert, eller hver lesing av et API.

En fil med hemmeligheter som nettstedet ditt leverte, for eksempel `/.env`, er en lekkasje, og regelbibliotekets regel **Sensitive file served** åpner en sak med alvorlighetsgraden Kritisk om den. En enkeltsideapps egen side for en sti den ikke har, er aldri en lekkasje. Se [En sensitiv fil nettstedet ditt leverte](/docs/telemetry/security-events#en-sensitiv-fil-nettstedet-ditt-leverte).

En trussel som et sikkerhetsprodukt skriver i loggene dine, for eksempel et CEF- eller LEEF-funn eller et IPS-funn fra en FortiGate, åpner en sak slik et tilkoblet produkts varsel gjør. **Åpne saker fra** på **Loggene dine** angir fra hvilken alvorlighetsgrad: **Høy og høyere** med mindre du velger en annen, eller **Aldri**.

En AWS-konto, et Google Cloud-prosjekt eller et Azure-abonnement som er koblet til under **Sky**, trenger ingen loggpipeline: Slå på **Skyrevisjonslogger** under **OneUptime-dataene dine** på **Tilkoblinger**, så leses revisjonsloggen sammen med kontoen. Se [Les revisjonsloggene til skykontoene dine](/docs/telemetry/security-events#les-revisjonsloggene-til-skykontoene-dine).

## Send det OneUptime finner til SIEM-et ditt

Jobber teamet ditt allerede i et SIEM, sender OneUptime funnene sine dit også. Klikk på **Legg til mål** under **Tilkoblinger → Send til SIEM-et ditt**, fyll inn region, instans og tjenestekontonøkkel for Google SecOps-instansen din, og klikk på **Send en testhendelse** før du lagrer. Se [Send sikkerhetshendelser til Google SecOps](/docs/integrations/google-secops#send-sikkerhetshendelser-til-google-secops).

## Feilsøking

:::details Turn on recommended er nedtonet
Rollen din kan ikke legge til deteksjonsregler, playbooks eller loggkilden. Spør en Prosjekteier, en Prosjektadministrator eller en Sikkerhetsadministrator, eller be dem gi deg rollen Sikkerhetsadministrator.
:::

:::details Turn on recommended kunne ikke slå på alt
Kortet nevner alt det ikke kunne slå på, og hvorfor: rollen din, planen din eller en feil hos OneUptime. Alt annet er slått på. Rett det kortet nevner, og klikk deretter på **Prøv igjen**: bare det som fortsatt mangler, slås på, og ingenting legges til to ganger.
:::

:::details Testangrepet åpnet ingen sak
Saken åpnes som regel før knappen svarer; når regelen fortsatt henger etter, sier den fra, og saken åpnes innen et minutt. Se under **Sikkerhetssaker** igjen, og sjekk under **Deteksjoner** at brute force-regelen er slått på.
:::

:::details Det kommer ingen sikkerhetshendelse fra loggene mine
Sjekk at **Finn sikkerhetshendelser i loggene dine** er slått på, og at kortet **Loggene dine** viser når det sist ble sjekket. Bare typene linjer i tabellen over blir hendelser: En server som ikke sender SSH-, sudo-, Windows-, revisjons-, CEF-, LEEF-, brannmur- eller tilgangslogger, har ingenting å finne. Lim inn en av linjene i **Sjekk en logglinje** på **Loggene dine** for å se om OneUptime leser den.
:::

:::details Oversikt sier at den siste sikkerhetshendelsen kom for dager siden
Ingenting har nådd Security siden da. Åpne **Tilkoblinger**, og sjekk at **Loggene dine** og hver tilkobling fortsatt er slått på, og når hver sist sjekket.
:::

:::details Kortet som slår på Security, er borte
Noen la det bort med **Skjul**. Så lenge ingenting overvåkes for trusler ennå, tilbyr **Oversikt** **Sett opp Security**, som henter det tilbake.
:::

## Neste steg

:::cards
- [Sikkerhetshendelser (SIEM)](/docs/telemetry/security-events): Send hendelser, søk i dem og skriv deteksjonsregler.
- [Sikkerhetssaker og playbooks (SOAR)](/docs/telemetry/security-cases): Behandle sakene og svare med playbooks.
- [Trusseletterretning (STIX/TAXII)](/docs/telemetry/threat-intelligence): Sammenlign hendelsene dine med kjente ondsinnede indikatorer.
- [Google SecOps](/docs/integrations/google-secops): Hent inn deteksjoner fra Google SecOps, og send det OneUptime finner dit.
:::
