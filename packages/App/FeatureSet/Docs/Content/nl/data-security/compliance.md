# Compliance van Gegevensbeveiliging

Gegevensbeveiliging scoort negen kaders op basis van wat de scans vonden. Elk kader dekt de opslagen waarover zijn regels gaan - de AVG de opslagen met persoonsgegevens, PCI DSS de opslagen waarin kaartgegevens zijn gevonden, SOC 2 elke opslag - en of aan elk van zijn eisen wordt voldaan, volgt uit de controles die er bewijs voor leveren. **Gegevensbeveiliging → Compliance** toont de score van elk kader, hoeveel opslagen het dekt, en elke eis met het aantal openstaande problemen waardoor ze faalt. Elke resource die gegevensopslagen bevat - een Kubernetes-cluster, een Docker- of Podman-host, een database, een service of een cloud-resource - heeft een eigen pagina van dezelfde soort, waarop je kunt uitschakelen wat er niet voor geldt. Een score is bewijs voor een audit, geen certificaat: hij zegt wat OneUptime kan zien van de opslagen die het leest.

:::cards
- [De kaders](#de-kaders): De negen, en welke opslagen elk ervan dekt.
- [Hoe een kader wordt gescoord](#hoe-een-kader-wordt-gescoord): Eisen die slagen, falen of niet zijn beoordeeld.
- [Op de pagina van een resource](#op-de-pagina-van-een-resource): De compliance van één cluster, host, database, service of cloud-resource, en wat ervoor is uitgeschakeld.
- [Eisen en hun controles](#eisen-en-hun-controles): Elke eis, en de controles die er bewijs voor leveren.
- [Verwerkingsregister](#verwerkingsregister): Artikel 30 van de AVG, opgesteld uit je opslagen, met concepten van OneUptime AI die je bevestigt.
- [Effectbeoordelingen](#effectbeoordelingen): Een gegevensbeschermingseffectbeoordeling voor elke opslag die er een nodig heeft.
- [Auditbewijs](#auditbewijs): Wat een auditor onder elke eis leest, geëxporteerd met je register en de probleemgeschiedenis.
:::

## De kaders

| Kader | Volledige naam | Opslagen binnen de reikwijdte |
| --- | --- | --- |
| AVG | Algemene verordening gegevensbescherming van de EU | Opslagen die persoonsgegevens bevatten. |
| CCPA | California Consumer Privacy Act, zoals gewijzigd door de CPRA | Opslagen die persoonlijke informatie bevatten. |
| HIPAA | HIPAA Security Rule | Opslagen die gezondheidsgegevens bevatten. |
| PCI DSS | PCI DSS v4.0 | Opslagen waarin kaartnummers zijn gevonden. |
| SOC 2 | SOC 2 Trust Services Criteria | Elke gegevensopslag. |
| ISO 27001 | ISO/IEC 27001:2022 | Elke gegevensopslag. |
| NIST CSF | NIST Cybersecurity Framework 2.0 | Elke gegevensopslag. |
| LGPD | De Braziliaanse algemene wet gegevensbescherming | Opslagen die persoonsgegevens van personen in Brazilië bevatten. |
| DPDP | De Indiase Digital Personal Data Protection Act van 2023 | Opslagen die persoonsgegevens van personen in India bevatten. |

## Welke opslagen een kader dekt

Of een opslag binnen de reikwijdte valt, volgt uit de gegevens die erin zijn gevonden, dus dat verandert naarmate de scans meer vinden:

- **SOC 2, ISO 27001 en NIST CSF** zijn beveiligingskaders: ze dekken elke opslag, wat die ook bevat.
- **AVG, CCPA, HIPAA en PCI DSS** dekken de opslagen die een gegevenstype bevatten dat ze beschermen. Persoonsgegevens brengen de AVG en CCPA mee, gezondheidsgegevens ook HIPAA, en kaartnummers, beveiligingscodes van kaarten en vervaldatums van kaarten PCI DSS. Een opslag met alleen geheimen of bedrijfsdocumenten valt onder geen ervan.
- **LGPD en DPDP** zijn eigen wetten van landen: ze dekken de opslagen met persoonsgegevens van personen in Brazilië of in India, afgeleid uit gegevenstypen die bij dat land horen, zoals een Braziliaans CPF of een Indiaas Aadhaar-nummer.

[Gevoelige gegevenstypen](/docs/data-security/data-types#ingebouwde-gegevenstypen) somt elk gegevenstype op, met zijn land.

## Hoe een kader wordt gescoord

```mermaid title="Hoe over één eis wordt beslist"
flowchart TB
    start["Een eis van<br/>het kader"] --> evaluated{"Kunnen haar controles een opslag<br/>binnen de reikwijdte beoordelen?"}
    evaluated -->|"Nee"| none["Niet beoordeeld"]
    evaluated -->|"Ja"| open{"Staat een openstaand probleem<br/>van zijn controles op een<br/>opslag binnen de reikwijdte?"}
    open -->|"Ja"| failing["Faalt"]
    open -->|"Nee"| passing["Slaagt"]
```

- **Een eis slaagt** als geen openstaand probleem van de controles die eraan zijn gekoppeld op een opslag binnen de reikwijdte van het kader staat, en **faalt** als dat wel zo is.
- **Ze wordt niet beoordeeld** zolang van geen enkele opslag binnen de reikwijdte de configuratie is uitgelezen of de inhoud is gescand, of zolang geen van haar controles iets kan bepalen voor de opslag waarvan dat wel zo is. Artikel 5(1)(e) van de AVG, opslagbeperking, wordt niet beoordeeld tot is gezien dat een van je services een opslag binnen de reikwijdte gebruikt.
- **Aan twee eisen voldoet Gegevensbeveiliging zelf**: artikel 30 van de AVG, het register van verwerkingsactiviteiten, en ISO 27001 A.5.12, classificatie van informatie. Ze slagen zodra elke opslag binnen de reikwijdte is gelezen of gescand, en falen zolang dat voor een opslag niet zo is.
- **Ze is uitgeschakeld** als elke opslag binnen de reikwijdte hoort bij een resource die de eis heeft uitgeschakeld (zie [Op de pagina van een resource](#op-de-pagina-van-een-resource)).
- **De score** is het aandeel van de beoordeelde eisen van een kader dat slaagt, als geheel percentage: een uitgeschakelde eis telt niet voor en niet tegen. Een kader waarvan niets is beoordeeld, heeft geen score.

Alleen openstaande problemen tellen mee. Een probleem waarvan het risico is geaccepteerd, of dat geen probleem is, laat zijn eisen niet falen, dus een geaccepteerd risico is een beslissing die je audit op het probleem kan zien: wie het accepteerde, waarom, en tot wanneer.

## Op de pagina van een resource

Het menu van een resource krijgt een sectie **Beveiliging**, ingeklapt tot je die opent, zodra de resource een gegevensopslag bevat die Gegevensbeveiliging kent, in een project dat Gegevensbeveiliging gebruikt en voor wie gegevensopslagen mag lezen:

| Resource | De gegevensopslagen ervan |
| --- | --- |
| Kubernetes-cluster | De databases die erop draaien |
| Docker- of Podman-host | De databases die erop draaien |
| Database | De database zelf |
| Service | De telemetrie ervan: de logs, traces en uitzonderingen die de service verstuurt |
| Cloud-resource | De resource zelf: een bucket, een database of een datawarehouse |

- **Gegevensbeveiliging** somt die opslagen op, de riskantste eerst, en de openstaande problemen erop. Elk ervan opent in Gegevensbeveiliging, waar het wordt afgehandeld.
- **Compliance** scoort de kaders alleen voor die opslagen. De kaders die door hun gegevens van toepassing zijn, staan bovenaan; de uitgeschakelde, en die waarvoor geen van de opslagen gegevens bevat, zijn eronder ingeklapt.

Elk kader heeft een schakelaar, **Hier van toepassing**, en elk van zijn eisen ook. Schakel je er een uit, dan vallen de opslagen van de resource buiten dat kader, of buiten die eis, op de pagina van de resource en op **Gegevensbeveiliging → Compliance**, waar staat hoeveel opslagen op hun resources zijn uitgeschakeld. Schakel je hem weer in, dan tellen ze weer mee. Elke schakelaar wordt meteen opgeslagen, en elke wijziging wordt bewaard in de [Auditlogboeken](/docs/configuration/audit-logs) van het project.

Schakel je er een uit, dan verschijnt eronder de vraag **Waarom is dit hier niet van toepassing?** Een reden is optioneel: schrijf een korte en kies **Reden opslaan**, of **Niet nu** om het erbij te laten. Vanaf dan staat erbij wie hem heeft uitgeschakeld en wanneer, met de reden, en met **Reden toevoegen** of **Reden bewerken** om die later te schrijven of te wijzigen. Net als de schakelaar wordt de reden bewaard in het auditlogboek.

**Gegevensbeveiliging → Compliance** zegt hetzelfde voor elke resource. Een gekozen kader toont onder **Uitgeschakeld voor het hele kader** de resources die het helemaal hebben uitgeschakeld, en elke eis noemt onder haar status de resources die deze eis hebben uitgeschakeld: elk met een link naar de eigen Compliance-pagina, en met wie het uitschakelde, wanneer en waarom. Daar zet **CSV exporteren** ze in een kolom `Turned Off On`, en **JSON exporteren** in een lijst `turnedOff`.

Een opslag volgt de schakelaars van één resource. Een database die op een Kubernetes-cluster draait, of op een Docker- of Podman-host, volgt die van dat cluster of die host: schakel een kader uit voor het cluster, en het staat uit voor elke database erop. De eigen Compliance-pagina van de database zegt dat en linkt ernaartoe, met de schakelaars vergrendeld.

Beveiligingsleden, Beveiligingsbeheerders, Projectbeheerders en Projecteigenaren kunnen kaders en eisen in- en uitschakelen, zoals ze ook een controle kunnen afstellen. Beveiligingskijkers zien wat er is uitgeschakeld, en waarom.

## Eisen en hun controles

### AVG

| Eis | Wat ze vraagt | Controles |
| --- | --- | --- |
| Art. 5(1)(c) | Minimale gegevensverwerking | `production-data-in-non-production`, `stale-sensitive-data`, `new-personal-data-column`, `sensitive-data-in-telemetry`, `sensitive-data-to-ai`, `sensitive-data-in-ai-store` |
| Art. 5(1)(e) | Opslagbeperking | `stale-sensitive-data` |
| Art. 25 | Gegevensbescherming door ontwerp en door standaardinstellingen | `production-data-in-non-production`, `stale-sensitive-data`, `new-personal-data-column`, `sensitive-data-in-telemetry`, `sensitive-data-to-ai`, `sensitive-data-in-ai-store` |
| Art. 28 | Verwerkers | `sensitive-data-to-ai` |
| Art. 30 | Register van verwerkingsactiviteiten | Voldaan door Gegevensbeveiliging zelf |
| Art. 32 | Beveiliging van de verwerking | `public-read`, `public-write`, `public-access-not-blocked`, `internet-reachable`, `open-to-all-addresses`, `snapshot-public`, `snapshot-shared-externally`, `shared-with-external-accounts`, `readable-without-credentials`, `not-encrypted-at-rest`, `no-customer-managed-key`, `encryption-in-transit-not-enforced`, `weak-tls`, `no-backups`, `no-point-in-time-recovery`, `deletion-protection-off`, `deleted-data-not-recoverable`, `access-not-logged`, `shared-key-access`, `object-acls-enabled`, `many-readers`, `unused-access`, `secrets-stored`, `plaintext-passwords`, `secrets-in-telemetry` |
| Art. 44-49 | Doorgiften aan derde landen | `residency-violation` |

### CCPA

| Eis | Wat ze vraagt | Controles |
| --- | --- | --- |
| 1798.100(c) | Verzameling beperkt tot wat nodig is | `production-data-in-non-production`, `stale-sensitive-data`, `new-personal-data-column`, `sensitive-data-in-telemetry`, `sensitive-data-to-ai`, `sensitive-data-in-ai-store` |
| 1798.150 | Redelijke beveiligingsprocedures | `public-read`, `public-write`, `public-access-not-blocked`, `internet-reachable`, `open-to-all-addresses`, `snapshot-public`, `snapshot-shared-externally`, `shared-with-external-accounts`, `readable-without-credentials`, `shared-key-access`, `object-acls-enabled`, `many-readers` |

### HIPAA

| Eis | Wat ze vraagt | Controles |
| --- | --- | --- |
| 164.308(a)(4) | Beheer van informatietoegang | `unused-access` |
| 164.308(a)(7) | Calamiteitenplan | `no-backups`, `no-point-in-time-recovery`, `deletion-protection-off`, `deleted-data-not-recoverable` |
| 164.312(a)(1) | Toegangsbeheer | `public-read`, `public-write`, `public-access-not-blocked`, `internet-reachable`, `open-to-all-addresses`, `snapshot-public`, `snapshot-shared-externally`, `shared-with-external-accounts`, `readable-without-credentials`, `shared-key-access`, `object-acls-enabled`, `many-readers` |
| 164.312(a)(2)(iv) | Versleuteling en ontsleuteling | `not-encrypted-at-rest`, `no-customer-managed-key` |
| 164.312(b) | Auditcontroles | `access-not-logged` |
| 164.312(e)(1) | Beveiliging van overdracht | `encryption-in-transit-not-enforced`, `weak-tls` |

### PCI DSS

| Eis | Wat ze vraagt | Controles |
| --- | --- | --- |
| 3.3.1 | Gevoelige authenticatiegegevens worden na autorisatie niet bewaard | `card-security-codes-stored` |
| 3.4.1 | Kaartnummers worden gemaskeerd wanneer ze worden weergegeven | `card-numbers-readable`, `sensitive-data-in-telemetry` |
| 3.5.1 | Kaartnummers zijn onleesbaar waar ze ook worden opgeslagen | `not-encrypted-at-rest`, `no-customer-managed-key`, `card-numbers-readable` |
| 4.2.1 | Sterke cryptografie beschermt kaartgegevens tijdens overdracht | `encryption-in-transit-not-enforced`, `weak-tls` |
| 7.2 | Toegang wordt naar behoefte bepaald en toegekend | `public-read`, `public-write`, `public-access-not-blocked`, `internet-reachable`, `open-to-all-addresses`, `snapshot-public`, `snapshot-shared-externally`, `shared-with-external-accounts`, `readable-without-credentials`, `shared-key-access`, `object-acls-enabled`, `many-readers` |
| 7.2.4 | Accounts en hun toegang worden beoordeeld | `unused-access` |
| 8.3.2 | Authenticatiefactoren zijn onleesbaar wanneer ze worden opgeslagen | `plaintext-passwords` |
| 10.2 | Auditlogs leggen toegang tot kaartgegevens vast | `access-not-logged` |

### SOC 2

| Eis | Wat ze vraagt | Controles |
| --- | --- | --- |
| A1.2 | Back-up en herstel | `no-backups`, `no-point-in-time-recovery`, `deletion-protection-off`, `deleted-data-not-recoverable` |
| CC6.1 | Logische toegangsbeveiliging | `public-read`, `public-write`, `public-access-not-blocked`, `internet-reachable`, `open-to-all-addresses`, `snapshot-public`, `snapshot-shared-externally`, `shared-with-external-accounts`, `readable-without-credentials`, `not-encrypted-at-rest`, `no-customer-managed-key`, `shared-key-access`, `object-acls-enabled`, `many-readers`, `secrets-stored`, `plaintext-passwords`, `secrets-in-telemetry` |
| CC6.2 | Toegang wordt ingetrokken wanneer ze niet meer nodig is | `unused-access` |
| CC6.7 | Overdracht van informatie | `encryption-in-transit-not-enforced`, `weak-tls` |
| CC7.2 | Bewaking van systeemcomponenten | `access-not-logged` |

### ISO 27001

| Eis | Wat ze vraagt | Controles |
| --- | --- | --- |
| A.5.9 | Inventaris van informatie en andere gerelateerde bedrijfsmiddelen | `no-owner` |
| A.5.12 | Classificatie van informatie | Voldaan door Gegevensbeveiliging zelf |
| A.5.15 | Toegangsbeveiliging | `public-read`, `public-write`, `public-access-not-blocked`, `internet-reachable`, `open-to-all-addresses`, `snapshot-public`, `snapshot-shared-externally`, `shared-with-external-accounts`, `readable-without-credentials`, `shared-key-access`, `object-acls-enabled`, `many-readers` |
| A.5.18 | Toegangsrechten | `unused-access` |
| A.5.34 | Privacy en bescherming van persoonsgegevens | `production-data-in-non-production`, `stale-sensitive-data`, `new-personal-data-column`, `sensitive-data-in-telemetry`, `sensitive-data-to-ai`, `sensitive-data-in-ai-store` |
| A.8.11 | Maskeren van gegevens | `production-data-in-non-production`, `stale-sensitive-data`, `new-personal-data-column`, `sensitive-data-in-telemetry`, `sensitive-data-to-ai`, `sensitive-data-in-ai-store` |
| A.8.12 | Voorkomen van datalekken | `secrets-stored`, `secrets-in-telemetry` |
| A.8.13 | Back-up van informatie | `no-backups`, `no-point-in-time-recovery`, `deletion-protection-off`, `deleted-data-not-recoverable` |
| A.8.15 | Logging | `access-not-logged` |
| A.8.24 | Gebruik van cryptografie | `not-encrypted-at-rest`, `no-customer-managed-key`, `encryption-in-transit-not-enforced`, `weak-tls`, `plaintext-passwords` |

### NIST CSF

| Eis | Wat ze vraagt | Controles |
| --- | --- | --- |
| ID.AM-07 | Inventarissen van gegevens en metagegevens worden bijgehouden | `no-owner` |
| PR.AA-05 | Toegangsrechten worden beheerd | `public-read`, `public-write`, `public-access-not-blocked`, `internet-reachable`, `open-to-all-addresses`, `snapshot-public`, `snapshot-shared-externally`, `shared-with-external-accounts`, `readable-without-credentials`, `shared-key-access`, `object-acls-enabled`, `many-readers`, `unused-access` |
| PR.DS-01 | Gegevens in rust zijn beschermd | `not-encrypted-at-rest`, `no-customer-managed-key`, `secrets-stored`, `secrets-in-telemetry` |
| PR.DS-02 | Gegevens tijdens overdracht zijn beschermd | `encryption-in-transit-not-enforced`, `weak-tls` |
| PR.DS-11 | Back-ups van gegevens worden bewaard en getest | `no-backups`, `no-point-in-time-recovery`, `deletion-protection-off`, `deleted-data-not-recoverable` |
| DE.CM-09 | Gegevens en het gebruik ervan worden bewaakt | `access-not-logged` |

### LGPD

| Eis | Wat ze vraagt | Controles |
| --- | --- | --- |
| Art. 6 | Noodzakelijkheid en doelbinding | `production-data-in-non-production`, `stale-sensitive-data`, `new-personal-data-column`, `sensitive-data-in-telemetry`, `sensitive-data-to-ai`, `sensitive-data-in-ai-store` |
| Art. 33 | Internationale doorgifte van gegevens | `residency-violation` |
| Art. 46 | Beveiligingsmaatregelen | `public-read`, `public-write`, `public-access-not-blocked`, `internet-reachable`, `open-to-all-addresses`, `snapshot-public`, `snapshot-shared-externally`, `shared-with-external-accounts`, `readable-without-credentials`, `not-encrypted-at-rest`, `no-customer-managed-key`, `shared-key-access`, `object-acls-enabled`, `many-readers` |

### DPDP

| Eis | Wat ze vraagt | Controles |
| --- | --- | --- |
| Sec. 8(5) | Redelijke beveiligingswaarborgen | `public-read`, `public-write`, `public-access-not-blocked`, `internet-reachable`, `open-to-all-addresses`, `snapshot-public`, `snapshot-shared-externally`, `shared-with-external-accounts`, `readable-without-credentials`, `not-encrypted-at-rest`, `no-customer-managed-key`, `shared-key-access`, `object-acls-enabled`, `many-readers` |
| Sec. 8(7) | Wissing zodra het doel is bereikt | `production-data-in-non-production`, `stale-sensitive-data`, `new-personal-data-column`, `sensitive-data-in-telemetry`, `sensitive-data-to-ai`, `sensitive-data-in-ai-store` |
| Sec. 16 | Doorgifte buiten India | `residency-violation` |

## Verwerkingsregister

Artikel 30 van de AVG vraagt je een register van je verwerkingsactiviteiten bij te houden. Gegevensbeveiliging schrijft het deel ervan dat gaat over waar persoonsgegevens worden bewaard: één rij voor elke opslag die persoonsgegevens bevat. Het is de kaart **Verwerkingsregister** onderaan **Gegevensbeveiliging → Compliance**, met **CSV exporteren** en **JSON exporteren**.

| Kolom | Waar ze vandaan komt |
| --- | --- |
| Opslag, soort, provider en regio | Discovery |
| Omgeving | De tags of de naam van de opslag, of wat je instelt |
| Gevoeligheid, categorieën en gegevenstypen | Wat de scans vonden, of de gevoeligheid die je instelt |
| Eigenaren | De eigenaren van de opslag, personen en de leden van zijn teams |
| Doel | Wat je in het **Doel** van de opslag schrijft of bevestigt: waarom hij persoonsgegevens bevat. OneUptime vult het in voor de opslag die het voor je beveiliging bewaart |
| Bewaartermijn | Wat je in de **Bewaartermijn** van de opslag schrijft of bevestigt: hoe lang gegevens erin worden bewaard. OneUptime vult die in voor de opslag die het voor je beveiliging bewaart, en voor de telemetrie van een service op basis van de bewaartermijn voor telemetrie van je project |
| Wie kan lezen | Wie een opslag kan lezen die OneUptime voor je beveiliging bewaart |
| Kaders | De kaders waaronder de opslag door zijn gegevenstypen valt |
| Opgegeven door | OneUptime, voor de opslag die het voor je beveiliging bewaart |
| Rechtsgrond | Wat je schrijft of bevestigt: de rechtsgrond van de opslag volgens artikel 6 van de AVG, een van toestemming, overeenkomst, wettelijke verplichting, vitale belangen, taak van algemeen belang en gerechtvaardigde belangen. Gerechtvaardigde belangen voor de opslag die OneUptime voor je beveiliging bewaart |
| Betrokkenen | Wat je schrijft of bevestigt: over wie de gegevens van de opslag gaan, zoals klanten, gebruikers, medewerkers of patiënten |
| Ontvangers | Afgeleid uit de gegevensstromen van de opslag: de externe hosts en AI-aanbieders waarnaar de gegevens worden gestuurd, en de opslagen die er een kopie van bevatten |
| Doorgiften | Afgeleid uit de regio van de opslag, de regio's waarnaar de cloud hem kopieert en de regio's van de kopieën, afgezet tegen de landen van de betrokkenen: elke doorgifte buiten die landen, of waarom die niet bekend is |
| Effectbeoordeling | Of de opslag een gegevensbeschermingseffectbeoordeling nodig heeft, en hoe die ervoor staat: niet nodig, nodig, opgesteld of bewerkt |
| Wacht op beoordeling | De velden waarvan het concept op een persoon wacht. Een concept staat nooit in het register, en ook niet in de exports ervan, totdat iemand het bevestigt |

Voor een opslag die Gegevensbeveiliging heeft gevonden, kan geen scan weten waarom hij persoonsgegevens bevat, hoe lang, op welke grond of over wie: schrijf dat in de **Instellingen** ervan, of bevestig de concepten van OneUptime AI. Het register en de scores worden ook geleverd door de API van Gegevensbeveiliging, op `/data-security/record-of-processing`, `/data-security/compliance` en, voor één resource, `/data-security/resource-compliance`, voor iedereen die gegevensopslagen mag lezen (zie [Integraties van Gegevensbeveiliging](/docs/data-security/integrations#api-terraform-en-mcp)).

### De concepten van OneUptime AI

OneUptime AI stelt het **Doel**, de **Bewaartermijn**, de **Rechtsgrond** en de **Betrokkenen** van een opslag op uit wat Gegevensbeveiliging ervan weet: de gevonden gegevenstypen, de naam, tags en beschrijving, de services die de opslag gebruiken en waarvoor hun teams schreven dat ze dienen, waar de gegevens naartoe gaan en waar ze worden bewaard. Het ziet nooit een waarde van je gegevens (zie [OneUptime AI in Gegevensbeveiliging](/docs/data-security/ai)).

- **Een concept is gemarkeerd als Concept** en zegt waarom, met de feiten waarop het berust één klik verderop. Het staat pas in het register als je op **Bevestigen** drukt, of het met **Bewerken** in je eigen woorden schrijft.
- **Je eigen woorden worden nooit door een concept vervangen.** Voor een veld dat je zelf schreef, wordt nooit meer een concept opgesteld. Een concept dat je bevestigde, wordt alleen opnieuw opgesteld als een feit waarop het berust verandert, en dan wordt het voorgesteld, niet toegepast: gemarkeerd als **Wijziging voorgesteld**, met wat er veranderde, **Nieuw concept gebruiken** en **Huidige behouden**.
- **Concepten beoordelen**, op de kaart **Verwerkingsregister**, loopt één voor één de opslagen langs waarvan de concepten op je wachten. De **Instellingen** van een opslag hebben dezelfde velden, met **Opstellen met OneUptime AI** voor de lege.
- **Uit zichzelf** stelt OneUptime AI eens per dag de lege velden van de riskantste opslagen op, zolang **Aan nieuwe problemen werken** aan staat onder **Gegevensbeveiliging → AI**, zoals je AI-regels toestaan.

De bewaartermijn van de telemetrie van een service, de ontvangers en de doorgiften worden met gewone code afgeleid, nooit als concept opgesteld. De concepten zijn een startpunt, geen juridisch advies: laat ze controleren door wie verantwoordelijk is voor je compliance.

### Opslag die OneUptime voor je beveiliging bewaart

Vier opslagen bevatten met opzet IP-adressen en gebruikersnamen, om je netwerk te beschermen: **Beveiligingsgebeurtenissen**, **Network Flows**, **Beveiligingsadreskluis** en **Beveiligingsgebruikerskluis**. Het register noemt elke opslag daarvan die je project heeft. OneUptime geeft ze op in plaats van ze te vinden: wat ze bevatten, is bij ontwerp bekend, dus geen scan leest ze, geen controle geldt voor ze, en dat ze deze adressen en namen bevatten, is nooit een probleem, want daar zijn ze voor. Ze tonen **Opgegeven door OneUptime** onder **Gegevensopslagen**, en het **Overzicht** en de scores van de kaders laten ze weg.

| Opslag | Wat erin staat | Bewaartermijn | Wie hem kan lezen |
| --- | --- | --- | --- |
| Beveiligingsgebeurtenissen | De IP-adressen, gebruikersnamen en e-mailadressen van wie iets deed en waar dat aan raakte | De [bewaartermijn voor telemetrie](/docs/telemetry/data-retention) van je project, gelezen telkens als het register wordt gelezen, zodat een wijziging meteen geldt | Projecteigenaren, Projectbeheerders, Beveiligingsbeheerders, Beveiligingsleden, Beveiligingskijkers en iedereen met Read Security Event |
| Network Flows | De IP-adressen van wie met wie communiceerde | 30 dagen nadat een flow binnenkomt | Iedereen die netwerkapparaten mag lezen |
| Beveiligingsadreskluis | Het IP-adres achter elk token dat een IP-adresregel die hasht achterliet in de logs en traces die [Beveiligingsgebeurtenissen](/docs/telemetry/security-events) leest | 30 dagen nadat een adres voor het laatst is gezien | Alleen de scans van Beveiligingsgebeurtenissen, binnen OneUptime: geen persoon, pagina, export, API of AI-tool |
| Beveiligingsgebruikerskluis | De gebruiker achter elk token dat een regel die hasht achterliet waar [Beveiligingsgebeurtenissen](/docs/telemetry/security-events) een gebruiker leest in de logs en traces | 30 dagen nadat een gebruiker voor het laatst is gezien | Alleen de scans van Beveiligingsgebeurtenissen, binnen OneUptime: geen persoon, pagina, export, API of AI-tool |

Het doel van elk is "Netwerk- en informatiebeveiliging (overweging 49 AVG)". Om je eigen doel of bewaartermijn te schrijven, gebruik je **Register bewerken** in de **Instellingen** van de opslag: een veld dat je leeg laat, houdt dat van OneUptime.

Een opslag staat erin zolang je project de gegevens ervan bewaart: de adreskluis zolang een ingeschakelde IP-adresregel logs of traces hasht die Beveiligingsgebeurtenissen leest, de gebruikerskluis zolang een ingeschakelde regel met een ander patroon dat doet, en elk nog 31 dagen daarna (zie [Gevoelige gegevens opschonen](/docs/telemetry/drop-filters-and-scrub-rules#gevoelige-gegevens-opschonen)). Zodra de gegevens weg zijn, wordt de opslag gearchiveerd, en die komt terug met je doel en bewaartermijn als de gegevens terugkomen.

Om één persoon te wissen uit “Beveiligingsgebruikerskluis”, en uit de events en cases die hen daardoor noemen, dient u een wisverzoek in: zie [Een persoon wissen](/docs/telemetry/security-events#een-persoon-wissen).

## Effectbeoordelingen

Artikel 35 van de AVG vraagt om een gegevensbeschermingseffectbeoordeling vóór een verwerking die waarschijnlijk een hoog risico inhoudt. Gegevensbeveiliging zegt welke opslagen er een nodig hebben: een opslag met bijzondere persoonsgegevens, zoals gezondheidsgegevens, gegevens over veel personen (ongeveer 100.000 records of meer), of gegevens die de landen van de betrokkenen verlaten.

De **Effectbeoordeling** van een opslag, in het menu ervan onder **Instellingen**, zegt waarom de opslag er een nodig heeft, of dat dat niet zo is. **Effectbeoordeling opstellen** vraagt OneUptime AI om de vier delen die artikel 35, lid 7, vraagt, op basis van het register van de opslag, de openstaande problemen en de onlangs herstelde, hoe blootgesteld de opslag is, hoeveel er erbij kunnen en de versleuteling:

| Deel | Artikel |
| --- | --- |
| De verwerking en de doeleinden ervan | Art. 35(7)(a) |
| Noodzaak en evenredigheid | Art. 35(7)(b) |
| Risico's voor de betrokkenen | Art. 35(7)(c) |
| Maatregelen om de risico's aan te pakken | Art. 35(7)(d) |

Elk deel zegt wie het schreef en wanneer, met de feiten waarop een opgesteld deel berust. **Bewerken** maakt een deel van jou, en het wordt nooit opnieuw opgesteld; **Opnieuw opstellen** stelt alleen de delen op die niemand bewerkte. Een deel dat is geschreven op feiten die sindsdien zijn veranderd, meldt dat. **PDF exporteren** en **Markdown exporteren** downloaden de effectbeoordeling.

## Auditbewijs

**Auditbewijs**, bij het kader dat je kiest op **Gegevensbeveiliging → Compliance**, is wat een auditor leest onder elk van de eisen ervan, over de afgelopen 30, 90, 180 of 365 dagen:

- de opslagen binnen het bereik van de eis, en hoe de controles ervan ervoor staan;
- de problemen van die controles die in de periode zijn geopend en hersteld, en hoe snel ze zijn hersteld;
- de risico's die eronder zijn geaccepteerd, met hun redenen en vervaldatum;
- de resources die de eis hebben uitgeschakeld, en waarom.

**Bewijs opstellen** vraagt OneUptime AI om een alinea onder elke eis, gebonden aan die feiten; **Bewerken** maakt een alinea van jou, en die wordt nooit opnieuw opgesteld. Een eis zonder alinea toont het bewijs zoals het is. **PDF exporteren** en **Markdown exporteren** downloaden het bewijs met twee bijlagen: het verwerkingsregister van de opslagen binnen bereik, en de probleemgeschiedenis die het aanhaalt.

## Volgende stappen

:::cards
- [Controles en problemen van Gegevensbeveiliging](/docs/data-security/checks-and-issues): De controles achter elke eis, en hoe je ze oplost.
- [Gegevensstromen, toegang en residentie](/docs/data-security/flows-access-residency): Residentieregels, voor doorgiften onder de AVG, LGPD en DPDP.
- [Gevoelige gegevenstypen](/docs/data-security/data-types): De gegevenstypen die een opslag binnen de reikwijdte van een kader brengen.
:::
