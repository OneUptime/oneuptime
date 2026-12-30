# Integraties van Gegevensbeveiliging

Gegevensbeveiliging heeft geen eigen oproepsysteem of beveiligingswachtrij. Het geeft wat het vindt door aan de delen van OneUptime die dat al hebben: een kritiek probleem wordt een beveiligingszaak, het kan de dienstdoende oproepen of een incident melden, en elk nieuw probleem wordt gemaild aan de eigenaren van de opslag. Workflows, OneUptime AI, de API, Terraform en de MCP-server bereiken alles wat het bewaart.

:::cards
- [Security Operations](#security-operations): Een beveiligingszaak voor elke opslag met een kritiek probleem.
- [Was het een datalek?](#was-het-een-datalek): Elke kritieke blootstelling beoordeeld: hoe lang, wie de gegevens kon lezen, van wie ze waren, en de datalekwetten die van toepassing kunnen zijn.
- [Waarschuwingen en on-call](#waarschuwingen-en-on-call): De dienstdoende oproepen wanneer een probleem als kritiek opent of kritiek wordt.
- [Incidenten](#incidenten): Een incident melden voor een inbreuk die je incidentproces moet afhandelen.
- [Eigenaren](#eigenaren): Van wie elke opslag is, met de hand of door regels ingesteld, en de e-mail die de eigenaren krijgen.
- [OneUptime AI](#oneuptime-ai): Een probleem laten analyseren, een pull request openen die het oplost, of AI vragen gebruiken om vragen over je gegevens te stellen en het te laten handelen, met jouw goedkeuring.
- [Een blootstelling sluiten](#een-blootstelling-sluiten): Openbare toegang blokkeren of het delen stoppen, vanuit een probleem of een playbook, en een ontbrekende bescherming aanzetten vanuit een probleem.
:::

## Hoe het werkt

```mermaid title="Wat er volgt op een probleem"
flowchart TB
    issue["Een probleem<br/>opent,<br/>of opent opnieuw"] --> critical{"Is het kritiek?"}
    worse["Een open probleem<br/>wordt kritiek"] --> critical
    critical -->|"Ja"| soc["Een<br/>beveiligingszaak<br/>over de opslag"]
    critical -->|"Ja, als waarschuwingen<br/>aan staan"| alert["Een waarschuwing<br/>die<br/>de dienstdoende<br/>oproept"]
    critical -->|"Ja, als incidenten<br/>aan staan"| incident["Een incident<br/>dat je<br/>proces afhandelt"]
    issue --> owners["Een e-mail<br/>aan de<br/>eigenaren<br/>van de opslag"]
    issue --> flows["Workflows die<br/>problemen volgen"]
```

Elk hiervan draait wanneer een evaluatie een probleem opent, of opnieuw opent, en geen ervan wacht tot de andere opslagen van het project zijn gecontroleerd. Een open probleem dat kritiek wordt, zoals dat van een openbare bucket waarin een scan daarna kaartnummers vindt, start op dat moment zijn zaak, zijn waarschuwing en zijn incident. Wat een probleem in gang zet, wordt samen met het probleem geschreven: als de database net dan niet antwoordt of de server opnieuw start, probeert OneUptime het een kwartier lang opnieuw. De zaak, de waarschuwing, het incident en de e-mail komen één keer, telkens als het probleem opent, en niet een tweede keer omdat iemand er intussen een heeft opgelost of verwijderd, of omdat het probleem een tijd minder ernstig was. De waarschuwing van een probleem dat sluit, wordt op dezelfde manier opgelost. Wat elk ervan deed, en wat niet lukte, wordt in de **Tijdlijn** van het probleem geschreven, en de pagina van het probleem linkt naar de zaak, de waarschuwing en het incident die erdoor zijn gestart.

| Instelling | Standaard | Wat het doet |
| --- | --- | --- |
| **Beveiligingszaken openen** | Aan | Een kritiek probleem opent een beveiligingszaak, gegroepeerd per opslag. |
| **Waarschuwingen aanmaken** | Uit | Een kritiek probleem maakt een waarschuwing aan, die de dienstdoende oproept. |
| **Ernst van waarschuwing** | Leeg | De ernst van die waarschuwingen. Leeg is de zwaarste ernst van het project. |
| **Incidenten melden** | Uit | Een kritiek probleem meldt een incident, dat je incidentproces afhandelt. |
| **Ernst van incident** | Leeg | De ernst van die incidenten. Leeg is de zwaarste ernst van het project. |
| **Eigenaren op de hoogte stellen** | Aan | Elk nieuw probleem wordt gemaild aan de eigenaren van zijn opslag. |

## Security Operations

Elke opslag is een eigen entiteit in Security Operations, van het type **Gegevensopslag**. Met **Beveiligingszaken openen** aan wordt een kritiek probleem als detectie over de opslag naar Security Operations gestuurd:

- de bron is **Gegevensbeveiliging**, en de regel is naar de controle genoemd, zoals `Data Security: public-read`;
- ze is kritiek, dus de zaak die ze opent, krijgt de prioriteit Kritiek van het project;
- ze wordt gegroepeerd op de opslag: een tweede kritiek probleem op dezelfde opslag wordt toegevoegd aan de open zaak erover in plaats van een nieuwe te openen.

Vanaf daar wordt de zaak afgehandeld zoals elke andere: toegewezen, van notities voorzien, gesloten, en beantwoord door de playbooks van het project. De detecties van de opslag tellen mee voor zijn risico onder [Entiteitrisico](/docs/telemetry/security-entity-risk), net als die van elke entiteit. Zie [Beveiligingszaken en playbooks](/docs/telemetry/security-cases).

Elke beveiligingszaak, wat haar ook opende, toont de gegevens in gevaar onder **Impact**: de opslagen met gevoelige gegevens waar de zaak over gaat, en elke opslag waar haar gebruikers en rollen bij kunnen, de gevoeligste eerst, met wat elke opslag bevat, ongeveer hoeveel records, hoe blootgesteld hij is en hoeveel identiteiten erbij kunnen. Een sessie van een aangenomen rol die de zaak noemt, telt als die rol, en een e-mailadres als de cloudgebruikers waar het bij hoort. Er wordt gelezen met de eigen machtigingen van de lezer, dus een rol die Gegevensbeveiliging niet mag lezen, ziet dat dit deel ontbreekt.

Wijzigingen in je gevoeligste opslagen bereiken Security Operations als [beveiligingsgebeurtenissen](/docs/telemetry/security-events). Laat het activiteitenlogboek van een gekoppeld AWS-account een wijziging zien van wie bij een opslag met gegevens kan die **Beperkt** of **Vertrouwelijk** zijn, van de bescherming of van de snapshots van die opslag, dan wordt die wijziging één gebeurtenis: wat er is gedaan, met welke opslag, hoe gevoelig die is, wanneer en door wie, en of OneUptime het zelf deed. Vier kant-en-klare regels onder **Gegevensbeveiliging** in de **Regelbibliotheek** vinden de wijzigingen waarop je moet reageren: een bucket die openbaar is gemaakt, een databasesnapshot die is gedeeld, een database die is geëxporteerd, en een bucket waarvan de versleuteling, het versiebeheer of de toegangslogboeken zijn uitgezet.

## Was het een datalek?

Bij een kritieke blootstelling van een opslag met gegevens die **Beperkt** of **Vertrouwelijk** zijn - open voor iedereen op internet, gedeeld met accounts buiten de jouwe, of een snapshot die anderen kunnen herstellen - wordt de zaak vanzelf beoordeeld, zodra die opent. Elke andere zaak over een gegevensopslag wordt beoordeeld wanneer iemand op **Deze blootstelling beoordelen** drukt op het **Overzicht** ervan. Gewone code leidt de beoordeling af uit wat OneUptime heeft vastgelegd, en doet dat opnieuw elke keer dat die wordt gelezen:

- **Hoe lang het openstond**: vanaf de wijziging in het log van je cloud die de opslag blootstelde, als die werd vastgelegd in de 30 dagen voordat de blootstelling werd gevonden, en anders minstens sinds Gegevensbeveiliging die vond; tot de eigen respons van Gegevensbeveiliging de blootstelling sloot, een wijziging haar sloot, of een controle vaststelde dat ze gesloten was.
- **Wie het kon lezen**: of de opslag leesacties logde. Waar dat niet zo was, zegt de beoordeling "Leesacties zijn niet gelogd. Ga ervan uit dat de gegevens zijn gelezen." Ze telt de accounts buiten je bedrijf die de opslag konden lezen, en hoeveel daarvan hun toegang gebruikten terwijl die openstond, zonder ze ooit te noemen. Is de opslag een S3-bucket die zijn servertoegang logt, dan leest **Toegangslogs lezen** die logs voor de periode, en leest Data Security ze zelf voordat OneUptime AI de beoordeling uitschrijft: hoeveel leesacties kwamen van iedereen op internet, van accounts buiten je bedrijf en van aanvragers die het niet kan plaatsen, hoeveel objecten werden gelezen en hoeveel werd verstuurd. Wie mag zien wie de opslag kan bereiken, ziet welke externe accounts hem lazen; de case, OneUptime AI en een export houden alleen de aantallen. Logs die maar deels zijn gelezen, tonen nooit dat niemand de gegevens las.
- **Van wie de gegevens waren**: wat de opslag bevat, ongeveer hoeveel records, over wie ze gaan, en waar de betrokkenen wonen, volgens de gegevens en volgens wat iemand aangeeft. Een persoon noemt een regio, of elke Amerikaanse staat, het District of Columbia, Puerto Rico, Guam en de Amerikaanse Maagdeneilanden. Een persoon zegt ook of je organisatie de gegevens voor een andere organisatie bewaart, als haar leverancier, dienstverlener of verwerker: pas dan komen de meldingen erbij die de wet een bewaarder van de gegevens aan de eigenaar ervan laat sturen.
- **De te roteren geheimen**: elk geheim dat in de opslag is gevonden terwijl die openstond, naar type en vindplaats, nooit de waarde ervan.
- **De datalekwetten die van toepassing kunnen zijn**: elke rij van de tabel met datalekwetten van OneUptime, met wat die vraagt, van wie, de termijn gerekend vanaf het moment dat Gegevensbeveiliging de blootstelling vond, en wat iemand nog controleert voordat die van toepassing is.

De tabel omvat de artikelen 33 en 34 van de AVG, de artikelen 33 en 34 van de UK GDPR, de Breach Notification Rule van HIPAA, PCI DSS-eis 12.10.1 met daarnaast de eigen gepubliceerde regels van de kaartmerken - die van Visa, Mastercard en American Express -, de LGPD van Brazilië, de DPDP Rules van India en de CERT-In-richtlijnen, en de datalekwetten van elke Amerikaanse staat behalve West Virginia, en van het District of Columbia, Puerto Rico, Guam en de Amerikaanse Maagdeneilanden. Per staat staat er de melding aan de betrokkenen en, waar de wet van die staat ze van een bedrijf vraagt, de meldingen aan de procureur-generaal of een ander staatsbureau en aan de kredietbureaus, elk gelezen uit de eigen tekst van de wet. Voor een organisatie die de gegevens voor een andere bewaart, staat er ook de melding van elke staat aan de eigenaar van de gegevens, met de termijn zoals de wet die noemt - onmiddellijk, zo snel als praktisch mogelijk, of binnen een aantal uren of dagen -, en de melding van een verwerker aan zijn verwerkingsverantwoordelijke onder de AVG en de UK GDPR en die van een zakenpartner (business associate) aan zijn gedekte entiteit (covered entity) onder HIPAA. Een melding die de wet onmiddellijk vraagt, is de melding die het eerst moet worden gedaan. Waar de tekst van een wet op een vaste dag verandert, heeft de tabel een rij voor elke tekst, en de dag waarop Gegevensbeveiliging de blootstelling vond, bepaalt welke van toepassing is: de tekst van Vermont vanaf 1 januari 2027 geldt voor een blootstelling die vanaf die dag is gevonden, en de tekst daarvoor voor een die eerder is gevonden. Elke rij linkt naar de eigen tekst van de wet, de bron, en noemt de dag waarop die voor het laatst werd gecontroleerd. Zolang niemand heeft gezegd in welke staten de betrokkenen wonen, staan de wetten van de staten samen op de kaart, de meldingen van elke staat onder de naam ervan, en hoort OneUptime AI alleen hoeveel er van toepassing kunnen zijn. Wat de tabel niet omvat - een ander land; West Virginia, waarvan de wet niet uit een officiële bron kon worden gelezen; de meldingen aan de eigenaar van de gegevens, zolang niemand heeft gezegd van wie de gegevens zijn; de kaartmerken die geen termijn publiceren; waar je organisatie gevestigd is; je contracten - zegt de beoordeling in gewone woorden.

OneUptime AI werkt de beoordeling uit zoals je AI-regels voor Gegevensbeveiliging toestaan, of wanneer iemand erom vraagt: wat het betekent, een melding aan de toezichthouder, een melding aan de getroffen betrokkenen en een interne samenvatting en, waar je organisatie de gegevens voor een andere bewaart, een melding aan de eigenaar van de gegevens met de termijn van elke wet en wat de wet erin vraagt (zie [OneUptime AI in Gegevensbeveiliging](/docs/data-security/ai)). Elk concept wordt getoetst aan de feiten van de beoordeling: een getal of een wet die in geen ervan staat, laat het vervallen. Er wordt nergens iets naartoe verzonden: een melding is tekst die iemand bewerkt en kopieert, en de beoordeling en elk concept vermelden dat ze geen juridisch advies zijn.

De lezers van de zaak die ook de opslag en de bevindingen ervan mogen lezen, zien de beoordeling, omdat die noemt wat de opslag bevat. Beoordelen, concepten opstellen, een melding bewerken en aangeven waar de betrokkenen wonen en van wie de gegevens zijn vereisen daarnaast toestemming om de zaak te bewerken. Zie [Was het een datalek?](/docs/telemetry/security-cases#was-het-een-datalek) voor de kaarten van de zaak.

## Waarschuwingen en on-call

Met **Waarschuwingen aanmaken** aan maakt een kritiek probleem een waarschuwing aan, genoemd naar "Data Security:" en de titel en de opslag van het probleem. De waarschuwing roept de dienstdoende op via haar eigen regels, net als elke andere waarschuwing (zie [Waarschuwingen](/docs/alerts/index) en [Bereikbaarheid](/docs/on-call/index)). Een probleem heeft hoogstens één open waarschuwing tegelijk, hoe vaak het ook wordt geëvalueerd. **Ernst van waarschuwing** bepaalt de ernst van de waarschuwing; leeg gelaten is het de zwaarste ernst van het project.

Een waarschuwing eindigt samen met haar probleem: zodra het probleem niet meer openstaat - de controle slaagt, of een persoon markeert het als opgelost, accepteert het risico of zegt dat het geen probleem is - wordt de waarschuwing opgelost, en de **Tijdlijn** van het probleem vermeldt dat. Een probleem dat opnieuw opent, maakt een nieuwe waarschuwing aan.

Waarschuwingen staan standaard uit, omdat de meeste teams een bevinding van gegevensbeveiliging eerst in een beveiligingszaak willen zien. Zet ze aan als een openbare bucket met kaartnummers iemand wakker moet maken.

## Incidenten

Met **Incidenten melden** aan meldt een kritiek probleem een incident, genoemd zoals zijn waarschuwing, voor een inbreuk die je incidentproces moet afhandelen: on-call, werkruimtekanalen, statuspagina's en een postmortem (zie [Incidenten](/docs/incidents/index)). Een probleem heeft hoogstens één open incident tegelijk. **Ernst van incident** bepaalt de ernst van het incident; leeg gelaten is het de zwaarste ernst van het project.

Gegevensbeveiliging lost een incident nooit op, ook niet zodra zijn probleem is opgelost: een incident kan een statuspagina en een postmortem hebben, dus wie het afhandelt, sluit het. Een beveiligingszaak is de andere weg naar een incident: **Incident melden** op de zaak opent een incident dat eraan is gekoppeld (zie [Een incident melden](/docs/telemetry/security-cases#een-incident-melden)).

## Eigenaren

De eigenaren van een opslag zijn personen en teams, op de pagina **Eigenaren** van de opslag. Voor hen is een probleem bedoeld: zij krijgen de e-mail, en **Niemand is eigenaar van deze gevoelige opslag** faalt op een gevoelige opslag die er geen heeft.

Met **Eigenaren op de hoogte stellen** aan stuurt elke evaluatie die problemen op een opslag opent, zijn eigenaren één e-mail - de personen die eigenaar zijn, en de leden van de teams die eigenaar zijn, tot 50 - met als titel hoeveel nieuwe problemen de opslag heeft, zoals "Data Security: 2 new issues on orders-db". De e-mail somt de ernst en de titel van elk nieuw probleem en de gevoeligheid van de opslag op, en linkt naar de opslag. Hij bevat nooit een voorbeeld. De **Tijdlijn** van het probleem zegt naar hoeveel van de eigenaren de e-mail ging.

Zolang OneUptime AI zelf aan nieuwe problemen werkt, wacht de e-mail op de analyse, tot 10 minuten, en geeft elk geanalyseerd probleem twee extra regels: het oordeel en waarom, en de kortste weg naar opgelost. Elke eigenaar krijgt de regels die hij mag lezen: een eigenaar die het probleem niet mag lezen, krijgt er geen, en een regel die berust op iets wat hij niet mag lezen, wordt weggelaten.

### Eigenaarsregels en labelregels

Regels stellen eigenaren en labels voor je in, terwijl opslagen worden gevonden:

| Regel | Waar | Wat het doet |
| --- | --- | --- |
| **Eigenaarsregels** | **Gegevensbeveiliging → Regels → Eigenaarsregels** | Voegt gebruikers en teams als eigenaar toe aan elke opslag die overeenkomt |
| **Labelregels** | **Gegevensbeveiliging → Regels → Labelregels** | Voegt labels toe aan elke opslag die overeenkomt |

Een regel komt overeen met een opslag op zijn labels, op een patroon van zijn naam of zijn beschrijving, of op **Cloudtagpatroon**: een patroon dat wordt vergeleken met elke cloudtag van de opslag, geschreven als `key=value`. `^team=payments$` komt overeen met elke opslag met de tag `team=payments`, en `^env=` met elke opslag met een tag `env`. Een nieuwe opslag krijgt de regels van het project zodra hij wordt gevonden, en **Eigenaren op de hoogte stellen** van een eigenaarsregel bepaalt of de eigenaren die hij toevoegt een melding krijgen. [Label- en eigenaarsregels](/docs/configuration/label-and-owner-rules) zegt hoe elke regel overeenkomt en wanneer regels worden uitgevoerd.

### Eigenaren die OneUptime AI voorstelt

Een opslag zonder eigenaren kan ze van OneUptime AI krijgen. Het leest wat er al naar een eigenaar wijst - de cloudtags van de opslag, de services die de opslag gebruiken, de code-eigenaren van het bestand dat de opslag declareert, en wie de opslag heeft gewijzigd of toegevoegd - en stelt daaruit teams en personen van je eigen project voor. Er verandert niets totdat een persoon het goedkeurt onder **Eigenaren om te beoordelen**, op **Gegevensopslagen** of **Gegevensbeveiliging → AI**, en de toegevoegde eigenaren krijgen bericht zoals elke eigenaar. Rusten de eigenaren van drie of meer opslagen op één tag of één begin van hun naam, dan stelt het ook de eigenaarsregel voor die de volgende zulke opslag van een eigenaar voorziet, en die na goedkeuring bij de **Eigenaarsregels** komt. [OneUptime AI in Gegevensbeveiliging](/docs/data-security/ai) zegt wat het verstuurt en wanneer het draait.

## Workflows

**Gegevensopslag** en **Gegevensbeveiligingsprobleem** zijn workflowtriggers, elk met **Bij aanmaken**, **Bij bijwerken**, **Bij aanmaken of bijwerken** en **Bij verwijderen**. Kies ze in het paneel **Trigger toevoegen**, onder **OneUptime-resources**.

- **Gegevensbeveiligingsprobleem → Bij aanmaken** draait wanneer een probleem voor het eerst opent. Lees de ernst ervan in een blok **Als / Anders**, en plaats kritieke problemen in een kanaal of open een ticket in je tracker.
- **Gegevensbeveiligingsprobleem → Bij bijwerken**, met **Velden om te volgen** ingesteld op de status, draait wanneer een probleem wordt opgelost, geaccepteerd of opnieuw opent.
- **Gegevensopslag → Bij aanmaken** draait wanneer Discovery een opslag vindt, bijvoorbeeld om een team over elke nieuwe bucket te informeren.
- **Gegevensopslag → Bij bijwerken**, met **Blootstelling** en **Gevoeligheid** onder **Velden om te volgen**, draait wanneer OneUptime ziet dat een opslag nu openbaar is, of gevoeligere gegevens bevat dan eerst. Volg **Gearchiveerd** om te horen dat een opslag uit je cloud is verdwenen, of terug is.

OneUptime bekijkt elke opslag steeds opnieuw. Wat bij elke ronde verandert, start alleen een workflow die precies dat veld volgt: wanneer de opslag voor het laatst is gezien, gelezen, gescand of gebruikt, wanneer hij weer wordt gescand, hoeveel hij bevat, en wanneer zijn tabellen voor het laatst zijn verzameld, hoeveel het er waren en wat is overgeslagen. Een workflow zonder **Velden om te volgen** draait bij elke andere wijziging.

Zie [Workflowtriggers](/docs/workflows/triggers) voor de velden die elke trigger doorgeeft.

## Pull requests

Een lek is het goedkoopst op te lossen voordat het wordt gemerged. In een repository die onder **Code** is gekoppeld en waarvoor productiebeoordelingen aan staan, heeft de beoordeling van elke pull request een gedeelte **Gevoelige gegevens**, gelezen uit de diff: code die persoonsgegevens of een geheim naar telemetrie schrijft, in een log, een span, een metriek, het bericht van een uitzondering, het rapport van een error tracker of de gebruiker of de tags van een opgenomen sessie, infrastructuurcode die een opslag openbaar maakt of de versleuteling, back-ups of logging ervan uitzet, en migraties die kolommen toevoegen voor persoonsgegevens, wachtwoorden of kaartgegevens. Elk punt noemt de controle van Gegevensbeveiliging waarvoor de wijziging zou zakken zodra ze is uitgerold, en je eigen gegevenstypen worden aan hun naamhints herkend, zoals de scans ze lezen. Zie [Productiebeoordeling van pull requests](/docs/ai/ai-agent#productiebeoordeling-van-pull-requests).

Wat Gegevensbeveiliging weet, maakt die punten scherper, in de opmerking van een privérepository en, in Code, voor wie de bevindingen van Gegevensbeveiliging mag lezen: waar de telemetrie van de service in de afgelopen 7 dagen hetzelfde soort gegevens bevatte - of, voor de code van een web- of mobiele app, de sessieherhalingen van de RUM-applicatie ervan - de opschoonregel die ze bij de opname maskeert, en de opslag die een resource is, met de gevoeligheid ervan. Voor een migratie, alleen in een privérepository, noemt het punt de opslag waarin de tabel staat, wat die opslag bevat, of de opslag van buitenaf bereikbaar is of niet versleuteld is in rust, en de kolommen van de tabel waarin al hetzelfde soort gegevens is gevonden. Een opslag gemarkeerd als **Bewust openbaar** geeft geen punt omdat hij openbaar is. De opmerking van een openbare repository zegt alleen wat de diff laat zien.

**Lekken ontdekt vóór de merge**, op **Projectinstellingen → AI → AI-resultaten**, telt de lekken die beoordelingen in pull requests ontdekten, daar opgelost of nog niet, naast de problemen die de scans na het uitrollen van de code op dezelfde controles openden.

## OneUptime AI

Twee acties op een probleem vragen OneUptime AI om hulp. Beide sturen OneUptime AI de titel en de ernst van het probleem, de naam, soort en regio van de opslag, de gevoeligheid en gegevenstypen ervan, elk bij zijn naam (je eigen gegevenstypen bij de naam die je ze gaf), het bewijs, waarom de controle ertoe doet en de stappen die het oplossen - nooit de voorbeelden van een bevinding. Bij een telemetrieprobleem sturen ze ook waar elk soort gegevens is gevonden: het gegevenstype en het attribuut, de logtekst of de prompt waarin het staat, nooit een voorbeeld of een record. Beide vallen onder de schakelaars en limieten van OneUptime AI van het project. Wat elk ervan verstuurt, wat het nooit verstuurt en op welk model het draait, staat op [OneUptime AI in Gegevensbeveiliging](/docs/data-security/ai).

- **Probleem analyseren**, bovenaan de pagina van het probleem, laat OneUptime AI zijn analyse schrijven: of het probleem echt is, wat het in gevaar brengt, wat de oplossing zou breken en de kortste weg naar opgelost (zie [Controles en problemen van gegevensbeveiliging](/docs/data-security/checks-and-issues)). Ze verstuurt ook wie de opslag kan bereiken - elke toekenning en ongeveer wanneer die het laatst is gebruikt, en de diensten die haar gebruiken -, kopieën van de gegevens in andere opslag, de beveiligingszaken, de reactieactie die het probleem oplost, de repository en de bestanden die de opslag declareren, en hoeveel eigenaren ze heeft, nooit wie dat zijn. De analyse wordt bij het probleem bewaard, het oordeel in de **Tijdlijn** van het probleem. Wat werd verstuurd en het antwoord worden niet bewaard in **Projectinstellingen → AI → AI-activiteit**, die elk Projectlid en elke Kijker kan lezen: die regel zegt alleen dat de aanroep is gedaan en wat die kostte. Iedereen die het probleem kan lezen, kan het vragen, en **Uitleggen met AI** via de API en de MCP-server antwoordt met dezelfde analyse.
- **Oplossen met AI** vraagt OneUptime AI het probleem op te lossen in je infrastructuurcode - Terraform, CloudFormation, Bicep en dergelijke - met de kleinste wijziging waardoor de controle slaagt, en een pull request te openen. Bij een telemetrieprobleem vraagt het in plaats daarvan om een wijziging in de code van de service die de gegevens schrijft, op elke plaats waar ze zijn gevonden: laat de waarde weg, of maskeer of hash die voordat ze in een log of op een span komt. Daarvoor moet de repository met de infrastructuurcode van de opslag - of met de code van de service, bij een telemetrieprobleem - gekoppeld zijn onder **Code**: kies die onder **Repository** als je in meerdere kunt vragen. De pull request verschijnt onder **Code** (zie [Code](/docs/ai/ai-agent)). Beveiligingsleden en hoger kunnen erom vragen, in een repository die ze onder **Code** mogen wijzigen, zoals vragen aan AI daar vereist: een beveiligingsrol leest en wijzigt op zichzelf geen enkele repository, geef hun team dus ook **Read Code Repository** en **Edit Code Repository**. Als AI nu niet kan werken - het staat uit, het project heeft geen AI-tegoed meer, de daglimieten zijn bereikt of er is geen Runner online - zegt Oplossen met AI wat er opgelost moet worden, en start niets. Bij een probleem in de telemetrie van een service toont het eerst één pull request voor elk lek van de service, met waar de records zeggen dat elk wordt geschreven - nooit een waarde -, en waar de gegevens op meer dan drie plaatsen worden geschreven, voegt het in plaats daarvan één redactiestap met een test toe: zie [In de code oplossen](/docs/data-security/telemetry#in-de-code-oplossen).

OneUptime AI werkt ook uit zichzelf aan elk nieuw probleem, zoals je AI-regels toestaan: zie [OneUptime AI in gegevensbeveiliging](/docs/data-security/ai).

### AI vragen

**AI vragen** leest Gegevensbeveiliging en handelt erin met uw goedkeuring. Vraag op elke pagina van Gegevensbeveiliging welke gegevensopslagen kaartnummers bevatten, wat u eerst moet oplossen, of welke gegevensopslagen een rol kan bereiken als die uitlekt; op de pagina van een gegevensopslag of een probleem leest het eerst dat record. Het leest met deze hulpmiddelen, die met uw eigen rechten draaien:

| Tool | Wat het leest |
| --- | --- |
| `query_data_stores` | De opslagen, de riskantste eerst, op gevoeligheid, gegevenstype, blootstelling, provider of naam - of één opslag met wat waar is gevonden, wie erbij kan en de openstaande problemen ervan |
| `query_data_security_issues` | De problemen, de riskantste eerst, op status, ernst, opslag of controle - of één probleem met zijn bewijs en de oplossing voor zijn cloud |
| `query_data_store_access` | Wie bij een opslag kan, of elke opslag waar één principal bij kan |

Ze lezen gegevenstypen, locaties en aantallen, nooit de voorbeelden van een bevinding, gemaskeerd of niet. Nog twee lezen waar OneUptime AI aan werkt: `query_data_security_proposals` toont wat het voorstelt, en de gegevenstypen die het heeft gevonden en waar scans nog niet naar zoeken, elk met hoe het is aangetoond en de velden waarin het staat, nooit een waarde; `draft_data_security_rule` stelt uit uw zin een regel op en zegt welke gegevensopslagen die vandaag dekt. Het slaat niets op.

AI vragen doet wat de knoppen van Gegevensbeveiliging doen, elk door precies de wijziging door te voeren die zijn knop doorvoert, als u en met uw rechten:

| Actie | Wat het doet | Vraagt u eerst |
| --- | --- | --- |
| `scrub_data_security_finding` | **Opschonen** voor een bevinding in de telemetrie: de bewezen, nauwe opschoonregel ervan | In **Vragen voor actie**, en in elke modus als iets leest wat de regel verbergt |
| `judge_data_security_finding` | **Bevestigen**, of **Niet gevoelig** met uw reden, en hetzelfde voor vergelijkbare bevindingen | **Niet gevoelig** in elke modus; **Bevestigen** in elke modus als een kritiek probleem iemand in uw project alarmeert |
| `change_data_security_issue` | **Risico accepteren** met uw reden en een einddatum, **Geen probleem** met uw reden, **Heropenen** of **Toewijzen** | **Risico accepteren** en **Geen probleem** in elke modus |
| `set_data_store_owners` | Voegt de eigenaren van een gegevensopslag toe of verwijdert ze | In elke modus |
| `save_data_security_rule` | Slaat een uit uw zin opgestelde residentie-, eigenaars- of labelregel op, en past een eigenaars- of labelregel toe op de gegevensopslagen die hij vandaag dekt | In elke modus |
| `respond_on_data_store` | Een reactieactie via de cloudverbinding van de gegevensopslag, zoals **Openbare toegang blokkeren** | In elke modus |
| `fix_data_security_issue_with_ai` | **Oplossen met AI**: een pull request die iemand beoordeelt en samenvoegt. Een oplossing die al onderweg is, wordt niet twee keer gestart | In **Vragen voor actie** |
| `decide_data_security_proposal` | **Goedkeuren** of **Verbergen** voor wat OneUptime AI voorstelt. Een gevonden gegevenstype voegt u toe via het formulier in **Instellingen → Gegevenstypen**, dus hier kan het alleen worden afgewezen | In elke modus |

Elke actie toont eerst een kaart die in eenvoudige woorden zegt wat er verandert, wat niet meer werkt en wat het kost. In **Vragen voor actie** staat u elke actie toe of slaat u die over. In **Automatisch uitvoeren** wachten de acties hierboven die in elke modus vragen nog steeds op u: ze veranderen wie uw gegevens kan bereiken, laten een bevinding of een probleem niet meer meetellen, veranderen wie over een gegevensopslag wordt ingelicht, of zouden OneUptime AI zijn eigen voorstel laten goedkeuren. Namen van gegevensopslagen, locaties van bevindingen en bewijs komen uit uw clouds en van iedereen die erin schrijft, dus AI vragen handelt nooit omdat zulke tekst daarom vraagt, en elke actie wordt bij het uitvoeren opnieuw gecontroleerd, met uw rechten.

## Een blootstelling sluiten

Twee wijzigingen sluiten de blootstelling van een cloudopslag, elk via de cloudkoppeling van de opslag met **Gegevensbeveiligingsrespons** aangezet (zie [Gegevensbeveiliging instellen](/docs/data-security/setup#gegevensbeveiliging-een-blootstelling-laten-sluiten)), en zes andere zetten een instelling aan die een opslag beschermt, alleen vanuit zijn probleem:

- **Openbare toegang blokkeren**, op een S3-bucket, een Azure-opslagaccount of een Cloud Storage-bucket.
- **Delen intrekken**, op een RDS-snapshot, of op de gedeelde handmatige snapshots van een RDS-database, een Aurora-cluster of een DocumentDB-cluster.
- **Versiebeheer inschakelen**, **Voorlopig verwijderen inschakelen**, **Object-ACL's uitschakelen**, **Uniforme toegang inschakelen**, **Veilige overdracht vereisen** en **Herstel naar een tijdstip inschakelen**, op de opslagen die [Hier oplossen](/docs/data-security/checks-and-issues#hier-oplossen) noemt.

Een persoon voert er een uit vanuit een openstaand probleem dat ermee wordt opgelost, met **Hier oplossen** (zie [Controles en problemen van Gegevensbeveiliging](/docs/data-security/checks-and-issues#hier-oplossen)). Een playbook van Security Operations voert ze uit als stappen van de categorie **Indammen**, **Openbare toegang tot gegevensopslagen blokkeren** en **Delen van gegevensopslag intrekken**: op elke gegevensopslag waar de zaak over gaat, hoogstens 10, elk een stap die begint met **Goedkeuring nodig** aan. Een opslag die als **Bewust openbaar** is gemarkeerd, wordt nooit geblokkeerd. Hoe dan ook zegt de feed van de opslag wat er is gedaan, en wordt de opslag meteen opnieuw gecontroleerd, zodat het probleem oplost zodra de wijziging is doorgevoerd.

Het playbooksjabloon **Een gegevenslek dichten** beantwoordt de zaken die Gegevensbeveiliging opent: het mailt de eigenaren van de opslag, blokkeert openbare toegang en trekt het delen in zodra een mens elke stap goedkeurt, en voegt de checklist van de respons als taken aan de zaak toe - wie de gegevens las terwijl ze blootgesteld waren, of het een datalek is dat je moet melden, welke geheimen je moet vervangen en wat je opschrijft als de zaak sluit. Voeg het toe met **Maken op basis van sjabloon** bij de playbooks van het project. De kaart **Was het een datalek?** van de zaak beantwoordt elk van die taken (zie [Was het een datalek?](#was-het-een-datalek)).

## API, Terraform en MCP

Alles wat Gegevensbeveiliging bewaart, is een record van de OneUptime-API, gelezen met dezelfde machtigingen als in het dashboard (zie de [API-referentie](/docs/api-reference/api-reference)):

| Records | API-pad |
| --- | --- |
| Gegevensopslagen, hun tijdlijnen, hun bevindingen, wie erbij kan en elke identiteit die dat kan | `/data-store`, `/data-store-feed`, `/data-store-finding`, `/data-store-access`, `/data-security-identity` |
| Problemen, hun tijdlijnen, hun gekoppelde pull requests en gegevensstromen | `/data-security-issue`, `/data-security-issue-feed`, `/data-security-issue-pull-request`, `/data-security-flow` |
| Scans | `/data-security-scan` |
| Aangepaste gegevenstypen, controle-instellingen, compliance-instellingen en residentieregels | `/data-security-custom-data-type`, `/data-security-check-setting`, `/data-security-compliance-setting`, `/data-security-residency-rule` |
| De instellingen van het project | `/data-security-setting` |
| Eigenaren, eigenaarsregels en labelregels | `/data-store-owner-user`, `/data-store-owner-team`, `/data-store-owner-rule`, `/data-store-label-rule` |
| Wat OneUptime AI voorstelt voor een probleem, en waarom het wel of niet heeft gehandeld | `/data-security-ai-proposal`, `/data-security-ai-decision` |

Een paar antwoorden worden op verzoek berekend in plaats van opgeslagen. Elk ervan is een `POST`. Een API-sleutel krijgt wat zijn machtigingen en labels hem laten lezen. Wat een persoon vraagt, zoals een wijziging goedkeuren die OneUptime AI voorstelt, weigert een API-sleutel en zegt dat.

| Pad | Wat het doet | Wie het kan aanroepen |
| --- | --- | --- |
| `/data-security/overview` | De cijfers van het Overzicht: opslagen per gevoeligheid en categorie, openstaande problemen per ernst, de riskantste problemen en de laatste 30 dagen ervan | Een persoon of een API-sleutel |
| `/data-security/compliance` | De score en de eisen van elk kader | Een persoon of een API-sleutel |
| `/data-security/resource-scope` | De gegevensopslagen van één resource - een Kubernetes-cluster, een Docker- of Podman-host, een database, een service of een cloud-resource - en van welke resource ze de compliance-schakelaars volgen | Een persoon of een API-sleutel |
| `/data-security/resource-compliance` | De kaders van één resource: hun scores voor de opslagen ervan, en wat ervoor is uitgeschakeld | Een persoon of een API-sleutel |
| `/data-security/record-of-processing` | Het verwerkingsregister van de AVG, een rij voor elke opslag die persoonsgegevens bevat. Een opslag die OneUptime voor je beveiliging bewaart, heeft een object `declared`: het eigen doel en de eigen bewaartermijn, en wie hem kan lezen | Een persoon of een API-sleutel |
| `/data-store/<id>/declared` | Wat het register zegt over een opslag die OneUptime voor je beveiliging bewaart: wat erin staat, waarom, hoe lang en wie hem kan lezen | Een persoon of een API-sleutel |
| `/data-store/<id>/scan-now` | **Nu scannen**: bemonstert nu de inhoud van de opslag | Een persoon of een API-sleutel |
| `/data-store/<id>/check-now` | **Nu controleren**: leest de configuratie van de opslag opnieuw en voert de controles ervan uit | Een persoon of een API-sleutel |
| `/data-store-finding/<id>/scrub` | **Opschonen** op een telemetriebevinding | Een persoon |
| `/data-store-finding/<id>/drop-metric-impact` | Wat **Deze metriek verwerpen** zou verwerpen voor een bevinding in de naam van een metriek: hoeveel metrieken, en de monitoren, dashboards, SLO's en opnameregels die ze lezen | Een persoon of een API-sleutel |
| `/data-store-finding/<id>/drop-metric` | **Deze metriek verwerpen**: een pipelineregel voor metrieken die de nieuwe datapunten van die metrieken van de service voorgoed verwerpt. Hij neemt `{"confirmDataLoss": true}` aan | Een persoon |
| `/data-security-issue/<id>/explain` | **Uitleggen met AI**: de analyse van een probleem door OneUptime AI, zoals **Probleem analyseren** die schrijft. Het geeft de analyse die bij het probleem is bewaard als niets is veranderd waarop ze berust, en schrijft anders een nieuwe; `{"force": true}` schrijft een nieuwe, zoals **Opnieuw analyseren** | Een persoon |
| `/data-security-issue/<id>/analysis` | De analyse die bij het probleem is bewaard, zoals u die mag lezen. Het vraagt OneUptime AI nooit iets | Een persoon of een API-sleutel |
| `/data-security-issue/<id>/fix-with-ai` | **Oplossen met AI** op een probleem | Een persoon |
| `/data-store/<id>/response-actions` | Welke responsacties de opslag nu kan uitvoeren, en waarom niet | Een persoon of een API-sleutel |
| `/data-store/<id>/respond` | Eén responsactie op de opslag, zoals **Openbare toegang blokkeren** of **Versiebeheer inschakelen**, met het probleem van waaruit ze werd uitgevoerd | Een persoon |
| `/data-security-ai-proposal/<id>/approve` | **Goedkeuren** op een wijziging die OneUptime AI voorstelt, die daarmee wordt uitgevoerd met je eigen machtigingen. Neemt de `expectedPlanFingerprint` van het voorstel dat je te zien kreeg, en weigert een voorstel dat sindsdien is veranderd | Een persoon |
| `/data-security-ai-proposal/<id>/dismiss` | **Voorstel negeren**, met `{"reason": "..."}`, dat op de tijdlijn van het probleem komt | Een persoon |
| `/data-security-ai-proposal/<id>/undo` | **Ongedaan maken** op een wijziging die OneUptime AI heeft gedaan: die wordt teruggedraaid, en de opslag wordt opnieuw gecontroleerd | Een persoon |
| `/security-case/<id>/exposure-assessment` | De beoordeling van de blootstelling van een beveiligingszaak, zoals je die mag lezen: wat gewone code afleidt over de opslag waar de zaak over gaat, en de uitwerking van OneUptime AI | Een persoon of een API-sleutel |
| `/security-case/<id>/exposure-assessment/assess` | **Deze blootstelling beoordelen**: start de beoordeling van de zaak, van de opslag die `{"dataStoreId": "..."}` noemt als de zaak over meer dan één opslag gaat | Een persoon |
| `/security-case/<id>/exposure-assessment/draft` | **Opstellen met OneUptime AI**: OneUptime AI werkt elk deel uit dat niemand heeft bewerkt. Er wordt niets verzonden | Een persoon |
| `/security-case/<id>/exposure-assessment/edit` | Een deel in de eigen woorden van een persoon, zoals `{"part": "regulatorNotice", "markdown": "..."}`, waarvoor nooit opnieuw een concept wordt opgesteld | Een persoon |
| `/security-case/<id>/exposure-assessment/people` | Waar de betrokkenen over wie de gegevens gaan wonen, zoals `{"places": ["EEA", "GB"]}`; een lege lijst trekt het antwoord in | Een persoon |
| `/security-case/<id>/exposure-assessment/held-for` | Of je organisatie de gegevens voor een andere organisatie bewaart, `{"forAnother": true}` of `false`; `null` trekt het antwoord in | Een persoon |

De [Terraform-provider](/docs/terraform/index) heeft een resource voor elk soort record dat je aanmaakt - gegevensopslagen die je zelf toevoegt, aangepaste gegevenstypen, controle-instellingen, compliance-instellingen, residentieregels, eigenaars- en labelregels - genoemd naar het record, zoals `oneuptime_residency_rule`.

De [MCP-server](/docs/ai/mcp-server) heeft tools om aan te maken, op te halen, op te sommen, bij te werken, te verwijderen en te tellen voor deze records: Data Store, Data Store Finding, Data Store Access Entry, Data Security Identity, Data Flow, Data Security Issue, Data Security Scan, Custom Data Type, Check Setting, Compliance Setting, Residency Rule en Data Security Setting. Een AI-assistent kan dan met jouw machtigingen vragen welke opslagen kaartnummers bevatten, of wat er openstaat op een bucket. Hij heeft ook [de acties van AI vragen](#ai-vragen), elk één aanroep, en elk voert precies de wijziging door die zijn knop doorvoert, als u. De MCP-server kan niemand een kaart tonen, dus een actie waarvoor AI vragen in elke modus vraagt, wordt daar geweigerd: het antwoord zegt waarom en noemt de pagina in OneUptime waar u de wijziging doorvoert. Ook een schrijfactie op een van deze records die dezelfde wijziging doorvoert, wordt daar geweigerd, zoals de `status` van een probleem die via `update_data_security_issue` op `Accepted` wordt gezet, een gegevenstype dat wordt uitgezet of een plek die buiten de scans van een opslag wordt gelaten; elk ander veld verandert zoals voorheen.

## Volgende stappen

:::cards
- [Beveiligingszaken en playbooks (SOAR)](/docs/telemetry/security-cases): De zaken afhandelen die Gegevensbeveiliging opent.
- [Label- en eigenaarsregels](/docs/configuration/label-and-owner-rules): Hoe regels overeenkomen, en wanneer ze worden uitgevoerd.
- [Workflowtriggers](/docs/workflows/triggers): Een workflow uitvoeren wanneer een probleem opent of een opslag wordt gevonden.
- [Controles en problemen van Gegevensbeveiliging](/docs/data-security/checks-and-issues): Wat elk probleem betekent, en hoe je het oplost.
:::
