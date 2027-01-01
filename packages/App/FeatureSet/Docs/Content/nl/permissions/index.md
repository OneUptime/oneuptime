# Gebruikers, teams en machtigingen

Alles in OneUptime leeft binnen een **project**. Wie wat mag doen binnen dat project komt neer op drie dingen: de **gebruikers** erin, de **teams** waartoe die gebruikers behoren en de **machtigingen** die aan die teams zijn toegekend.

> [!IMPORTANT]
> **Gebruikers hebben nooit rechtstreeks machtigingen.** De toegang van een gebruiker is de vereniging van de machtigingen van elk team waartoe hij in dat project behoort. Wilt u veranderen wat iemand mag doen, verander dan zijn teamlidmaatschap of de machtigingen van dat team.

**Eigenaren** zijn een apart idee. Een eigenaar is degene die verantwoordelijk is voor een specifieke resource — een monitor, een incident, een dashboard. Eigenaren krijgen meldingen over hun resources, en machtigingen kunnen desgewenst worden beperkt tot "alleen de dingen die van mij zijn".

## Hoe toegang werkt

```mermaid title="Hoe een persoon en een API-sleutel toegang krijgen"
flowchart TB
    User["Een gebruiker<br/>(één account)"]
    subgraph Project["Een project"]
        direction TB
        Key["Een API-sleutel"]
        Team["Team"]
        Allow["Toegestane<br/>machtigingen,<br/>elk met<br/>een bereik:<br/>Alle, Eigen<br/>of Labels"]
        Block["Geblokkeerde<br/>machtigingen,<br/>die altijd winnen"]
        KeyRules["De eigen<br/>toegestane en<br/>geblokkeerde<br/>machtigingen<br/>van de sleutel"]
        Resources["Monitoren,<br/>incidenten,<br/>statuspagina's<br/>en meer"]
    end
    User -->|"lid van"| Team
    Team --> Allow
    Team --> Block
    Key --> KeyRules
    Allow -->|"bereiken"| Resources
    KeyRules -->|"bereiken"| Resources
    Block -.->|"nemen weg"| Resources
    Allow ~~~ Block
```

| Begrip | Wat het is |
| --- | --- |
| Gebruiker | Eén OneUptime-account. Eén login, een willekeurig aantal projecten. |
| Project | De tenantgrens. Monitoren, incidenten, teams en data horen bij precies één project. |
| Team | Een benoemde groep binnen een project die machtigingen draagt. |
| Teamlid | Een gebruiker die voor een team is uitgenodigd en heeft geaccepteerd. |
| Machtiging | Eén vermogen, bijv. `CreateProjectMonitor`, of een rol die er veel bundelt, bijv. `MonitorAdmin`. |
| Aangepaste rol | Een set machtigingen die u één keer een naam geeft en aan teams en API-sleutels geeft. |
| Bereik | Hoe ver een toegestane machtiging reikt: alle resources, alleen eigen of alleen gelabelde. |
| Eigenaar | Een gebruiker of team dat verantwoordelijk is gemaakt voor één specifieke resource. |
| Label | Een tag die u op resources zet, gebruikt om machtigingen te beperken en om te ordenen. |

## Gebruikers

Een gebruikersaccount is globaal binnen de OneUptime-instantie — dezelfde login werkt in elk project waarvoor de gebruiker is uitgenodigd.

Een gebruiker zit "in" een project als hij lid is van **minstens één team** daarin. Er is geen aparte stap "gebruiker aan project toevoegen": iemand voor een project uitnodigen betekent hem voor een team uitnodigen.

:::steps
1. Open **Gebruikers** in het menu **Producten**, onder **Instellingen**, en klik op **Gebruiker uitnodigen**. De lijst toont iedereen in het project en de status van hun uitnodiging.
2. Typ het **E-mail**-adres. Wie nog geen OneUptime-account heeft, wordt ook om een **Naam** gevraagd.
3. Kies het **Team**, dat bepaalt wat de persoon mag doen, en klik op **Uitnodigen**.
4. De persoon accepteert via de bel rechtsboven, op **Projectuitnodigingen**, en hoort vanaf dan bij het project.
:::

- Uitnodigingen maken een openstaand teamlid aan. De gebruiker telt pas als projectlid — en krijgt pas enige machtiging — **nadat hij de uitnodiging heeft geaccepteerd.** Op een zelfgehoste server die [mensen zonder uitnodiging toevoegt](/docs/permissions/inviting-people#mensen-zonder-uitnodiging-toevoegen), telt hij meteen mee.
- **Gebruiker uitnodigen** begint bij het ledenteam van het project: het team dat `ProjectMember` voor het hele project heeft, dus **Members** tenzij u het hebt hernoemd. Kies een ander team om de persoon meer of minder toegang te geven. Er is niets gekozen wanneer u zelf niet voor dat team zou mogen uitnodigen — wie iemand uitnodigt, geeft de machtigingen van het team door, en u kunt alleen machtigingen doorgeven die u zelf hebt — of wanneer het project zo'n team niet heeft. Het beheerdersdashboard begint bij hetzelfde team waar een beheerder van de instantie iemand aan een project toevoegt: **Gebruiker uitnodigen** bij een project, **Aan project toevoegen** bij een gebruiker en bij meerdere gebruikers tegelijk, en de projecten die aan een [globale SSO-provider](/docs/identity/global-sso) zijn gekoppeld.
- Een gebruiker uit alle teams van een project verwijderen ontneemt hem de toegang tot dat project, vanaf zijn volgende verzoek — ook terwijl hij is aangemeld. Zijn account en zijn andere projecten blijven ongemoeid. Hij wordt van de bereikbaarheidsroosters, escalatieregels en overrides van het project gehaald, uit de rollen van de open incidenten en episodes en uit de eigenaren van de resources; opgeloste incidenten houden vast wie ze bezat en leidde.
- Op een zelf-gehoste installatie ontneemt het intrekken van iemands hoofdbeheerderstoegang in het Admin Dashboard hem die toegang vanaf zijn volgende verzoek — ook terwijl hij is aangemeld. Hij blijft aangemeld en houdt de projecten waarvan hij lid is.
- Wie een project verlaat, krijgt er geen meldingen meer van. Zijn eigen meldingsmethoden, -regels en -instellingen voor het project verdwijnen met zijn laatste team — e-mail, sms, oproep, WhatsApp, Telegram, push, webhook, Slack en Microsoft Teams, de e-mailsamenvatting en de nog niet verstuurde e-mail, het nummer voor inkomende oproepen en de dienstherinneringen —, zodat opnieuw lid worden met de standaardwaarden begint. Wat hem daarna nog noemt, zoals de gebruiker die een regel voor inkomende oproepen belt of een eigenaar die op een opgelost incident blijft staan, stuurt hem geen meldingen meer: namens een project wordt niets gestuurd naar iemand die er geen lid van is, en een openstaande uitnodiging is nog geen lidmaatschap. Op die plekken staat **Geen lid meer** naast de naam, zodat u er iemand anders kunt neerzetten. Bij iemand die is uitgenodigd en nog niet heeft geaccepteerd, staat in plaats daarvan **Uitnodiging nog niet geaccepteerd**. Als een override iemands meldingen doorstuurt naar iemand die het project heeft verlaten, wordt in plaats daarvan de persoon gealarmeerd voor wie de override geldt. Bij vertrek worden ook de MCP-clients losgekoppeld die de persoon met het project heeft verbonden, en zijn persoonlijke link naar de piketagenda toont vanaf dan een lege agenda. Op OneUptime Cloud bevestigt iemand die via de single sign-on van het project terugkomt dat opnieuw vanuit zijn mailbox.
- Als uw project SSO afdwingt en een gebruiker zich nog niet via de identityprovider heeft geauthenticeerd, geldt hij als niet-geautoriseerde SSO-gebruiker en ziet hij niets tot hij dat doet. Zie [SSO](/docs/identity/sso).
- Met SCIM ingesteld kan uw identityprovider gebruikers en hun teamlidmaatschappen automatisch aanmaken, bijwerken en verwijderen. Zie [SCIM](/docs/identity/scim).

## Teams

Teams zijn de weg waarlangs machtigingen bij mensen komen. Elk nieuw project begint met drie:

| Team | Machtiging die het heeft | Bewerkbaar |
| --- | --- | --- |
| Owners | `ProjectOwner` | Nee. Heeft altijd minstens één lid. |
| Admin | `ProjectAdmin` | Nee |
| Members | `ProjectMember` | Ja — dit is een vertrekpunt, pas het vrij aan |

De teams **Owners** en **Admin** zijn bewust vergrendeld: hun machtigingen zijn niet te bewerken en de teams kunnen niet worden verwijderd of hernoemd. Dat voorkomt dat een project zichzelf per ongeluk buitensluit. Het Owners-team moet altijd minstens één lid houden.

`ProjectOwner` is het hoogste toegangsniveau: facturatie, het project verwijderen en alles wat een beheerder kan. `ProjectAdmin` dekt alles behalve facturatie en het verwijderen van het project.

SMS, telefoonoproepen, WhatsApp of Telegram voor het project aan- of uitzetten valt onder facturatie, omdat elk bericht geld kost. Alleen `ProjectOwner`, de rol `BillingAdmin` (**Factureringsbeheerder**) en de machtiging `ManageProjectBilling` (**Manage Billing**) kunnen die schakelaars wijzigen, onder **Projectinstellingen > Meldingen > Meldingskanalen** — niet `ProjectAdmin`.

Geld toevoegen aan de vooruitbetaalde saldi van het project valt ook onder facturatie. Op OneUptime Cloud worden SMS, telefoonoproepen, WhatsApp en Telegram betaald uit het saldo onder **Projectinstellingen > Meldingen > Meldingskanalen**, en AI uit de AI-tegoeden onder **Projectinstellingen > AI > AI-tegoeden**. Alleen een Projecteigenaar of iemand met **Manage Billing** kan er geld aan toevoegen of hun **Automatisch bijvullen** wijzigen — een Projectbeheerder niet. Een melding over een saldo dat opraakt, noemt wie er geld aan kan toevoegen, en alleen die mensen krijgen een werkende knop **Aan saldo toevoegen** of een link naar de pagina.

Maak zoveel extra teams als u wilt — "Frontend-piket", "Support", "Alleen-lezen auditors" — en geef elk de machtigingen die het nodig heeft. Op OneUptime Cloud vraagt het aanmaken van een team en het wijzigen van zijn machtigingen het Scale-abonnement.

**Een team aanmaken** vraagt om een naam en zijn **Toegang**, dat wil zeggen wat de leden van het team mogen doen:

| Toegang | Wat de leden van het team mogen doen |
| --- | --- |
| Projectbeheerder | Alles in het project aanmaken, wijzigen en verwijderen, de instellingen inbegrepen. Niet de facturatie, en niet het project verwijderen. |
| Projectlid | Monitoren, incidenten, statuspagina's en de andere resources van het project aanmaken, wijzigen en verwijderen. |
| Kijker | Alles in het project lezen en niets wijzigen. |
| Machtigingen later kiezen | Nog niets. Bij het begin gekozen. |

:::steps
1. Open **Teams** in het menu **Producten**, onder **Instellingen**, en klik op **Team maken**.
2. Typ de **Naam** van het team en kies zijn **Toegang**. Een naam die een ander team van het project al heeft, wordt geweigerd, ongeacht hoofdletters en spaties, zodat elke teamkiezer de teams uit elkaar houdt. De beschrijving staat onder **Meer velden**.
3. Maak het team aan. Een team met een rol opent op zijn pagina **Leden**, klaar om mensen uit te nodigen; met **Machtigingen later kiezen** opent het op zijn pagina **Machtigingen**, waar u een smallere rol zoals `IncidentMember` of losse machtigingen toevoegt.
:::

De rol die u kiest, wordt de eerste machtiging van het team, voor alle resources in het project, zodra het team bestaat — precies alsof u hem met **Rol toevoegen** op de pagina Machtigingen van het team had toegevoegd. U krijgt alleen de rollen aangeboden die u zelf hebt, omdat iedereen die u voor het team uitnodigt de machtigingen ervan krijgt, en wie teams mag aanmaken maar niet mag wijzigen wat ze kunnen, wordt niets gevraagd. Kan de rol niet worden toegevoegd, dan wordt het team toch aangemaakt en verwijst een melding boven de lijst ernaar.

Waar u het vindt: open een team onder **Teams** om naar **Leden** en **Machtigingen** te gaan; zijn aangepaste rollen en **Machtigingen blokkeren** staan onder **Meer instellingen** onderaan de pagina Machtigingen, waarvan de ingeklapte kop toont hoeveel het team er van elk heeft. De lijst **Teams** markeert een team met dezelfde naam als een ander team, uit de tijd dat namen nog niet hoefden te verschillen, met **Zelfde naam als een ander team**, en zegt hoeveel het er zijn: vergelijk hun leden en hernoem er dan één met **Hernoemen** in de rij ervan.

De pagina van een team heeft een kaart **Gebruikt door**: de bereikbaarheidsbeleidsregels waarvan de escalatieregels het team oproepen, en alles wat het team in eigendom heeft, van monitoren en statuspagina's tot SLOs, dashboards, infrastructuur en incidenten. Een team verwijderen, op zijn pagina of vanuit de lijst, zegt dit eerst: zijn beleid roept zijn leden niet meer op, en het is er geen eigenaar meer van. Wat u niet mag openen, wordt geteld maar niet genoemd.

## Machtigingen

Een machtiging is één vermogen. Er zijn twee manieren om ze toe te kennen, en beide staan op het tabblad **Machtigingen** van het team.

### Rollen

Een rol bundelt een heel productgebied op een van drie niveaus:

- **Admin** — wat de Member doet, plus de eigen configuratie van het gebied, zoals de ernstniveaus en statussen van incidenten en waarschuwingen, monitorstatussen en onderhoudsstatussen.
- **Member** — het dagelijkse werk: de resources van het gebied aanmaken, wijzigen en verwijderen, met hun notities, eigenaren en templates. Voor statuspagina's en piket doet de Member alles wat de Admin doet.
- **Viewer** — alleen lezen.

`MonitorAdmin`, `IncidentMember`, `StatusPageViewer` enzovoort. Rollen zijn bijna altijd wat u wilt — ze blijven kloppen naarmate OneUptime functies toevoegt, omdat een nieuwe monitorgerelateerde tabel aan de bestaande monitorrollen wordt toegevoegd in plaats van een nieuwe toekenning van u te vragen.

**Rol toevoegen** vraagt eerst hoe ver de rol reikt. **Hele project** toont de vier rollen die het hele project bereiken — Projecteigenaar, Projectbeheerder, Projectlid en Kijker — elk met een regel over waarvoor hij dient. **Eén onderdeel** toont de onderdelen, elk met het pictogram van zijn product: kies er een, en dan het niveau. **Rollen zoeken** vindt elke rol op naam, onderdeel of wat hij doet.

Workflows en runbooks zijn de uitzondering. Beide voeren code uit in uw project — een workflow zijn stappen, een runbook zijn scripts op uw Runners —, dus `WorkflowMember` opent workflows en hun uitvoeringen en voert ze met de hand uit, en `RunbookMember` opent runbooks en hun uitvoeringen en voert ze uit: het start een uitvoering, voltooit of slaat de stappen ervan over en annuleert haar. Geen van beide maakt, wijzigt of verwijdert wat het uitvoert; `WorkflowAdmin` en `RunbookAdmin` bouwen ze. Een rol voert alleen de runbooks uit die zijn bereik bereikt, dus een `RunbookMember` die tot enkele labels is beperkt, voert de runbooks uit die ze dragen. Zie [Workflowmachtigingen](/docs/workflows/configuration#machtigingen) en [Runbookmachtigingen](/docs/runbooks/configuration#machtigingen).

De regels van een gebied (label-, eigenaar-, piket-, groeperings- en herinneringsregels), aangepaste velden, SLA's en geheimen zijn projectconfiguratie: ze vragen `ProjectAdmin`, welke gebiedsrol iemand ook heeft. Hetzelfde geldt voor API-sleutels, teams en hun machtigingen, labels, SSO en domeinen — de Settings-rollen zorgen voor de diensten, sondes, infrastructuur en integraties van het project, niet voor wie wat mag.

Facturatie heeft drie eigen rollen. `BillingViewer` leest de facturatie van het project — het abonnement, facturen, gebruik, saldi, AI-tegoeden, betaalmethoden en de factuurcontactgegevens — en wijzigt niets. `BillingMember` downloadt daarnaast facturen en wijzigt de factuurcontactgegevens. `BillingAdmin` doet wat `BillingMember` doet en zet SMS, telefoonoproepen, WhatsApp en Telegram aan en uit. Het abonnement, betaalmethoden of saldi wijzigen en facturen betalen vraagt `ProjectOwner` of **Manage Billing**; op de facturatiepagina's zijn die knoppen voor iedereen anders vergrendeld en zeggen ze wie ze mag gebruiken.

Alle {{PERMISSION_ROLE_COUNT}} rollen staan in de [Machtigingsreferentie](/docs/permissions/reference).

### Productniveaus

Een productniveau geeft een team één product, op één niveau, en verder niets van het project: `CloudAdmin`, `NetworkViewer`, `HostMember`. Elk niveau doet met de eigen records van het product wat een projectbrede rol met elk record doet:

- **Kijker** leest daar wat de rol Kijker leest, en wijzigt niets.
- **Lid** maakt ook de records van het product aan, wijzigt en verwijdert ze, zoals een Projectlid doet.
- **Beheerder** doet daar ook wat een Projectbeheerder doet: de instellingen van het product, zijn verbindingen en inloggegevens, en zijn label- en eigenaarregels.

Een niveau reikt nooit tot een ander product, en ook niet tot de instellingen, teams, leden, API-sleutels, SSO of facturatie van het project.

:::steps
1. Open de pagina **Machtigingen** van het team.
2. Kies onder **Producttoegang** een niveau voor elk product waarmee het team werkt. Maak het niveau van een product leeg om het team dat product weer af te nemen.
:::

- **Monitoren, Incidenten en de andere onderdelen met eigen rollen** geeft u met **Rol toevoegen**, onder **Eén onderdeel**. Dat geldt ook voor de Telemetry-rollen, voor Logboeken, Metrieken, Traces, Profielen en Uitzonderingen, en voor de Security-rollen.
- **AI / LLM, Inventaris en Formulieren** hebben alleen de niveaus Kijker en Beheerder, omdat een Projectlid daar niets wijzigt.
- **Een niveau is een machtiging zoals elke andere.** U kunt het in de tabel met machtigingen beperken tot enkele labels of tot eigen records, het blokkeren, het in een aangepaste rol opnemen of het aan een API-sleutel geven. Zoals bij elke machtiging kunt u een niveau alleen geven als u het zelf hebt, tenzij u Projecteigenaar bent. Als een blokkering u een deel van een niveau ontneemt, kunt u dat niveau ook niet geven; een Projecteigenaar kan dat nog wel, maar niet aan een API-sleutel. Een workflow handelt als Projectbeheerder, tenzij bij [Uitvoeren als](/docs/workflows/configuration#uitvoeren-als) iets anders is gekozen, dus hetzelfde geldt voor alles waarmee iemand in het hele project workflows kan bouwen, zoals Projectlid of `WorkflowAdmin`, als een blokkering u een deel van Projectbeheerder ontneemt.
- **Een niveau leest de records van het product, niet de telemetrie ervan.** Een team met `HostViewer` ziet de hosts van het project, en heeft voor hun grafieken ook `TelemetryViewer` nodig.
- **Monitorstatussen en sondes zijn van het hele project.** Elk lid leest hoe een status heet, net zoals het labels leest. Wie iets mag instellen waarvoor een sonde werkt, zoals een netwerkapparaat, een vCenter of een database, kiest daarvoor een van de sondes van het project.

### Granulaire machtigingen

Elk afzonderlijk vermogen is ook los toe te kennen — `CreateProjectMonitor`, `ReadProjectIncident`, `DeleteProjectStatusPage` en {{PERMISSION_TOTAL_COUNT}} andere. Gebruik deze als een rol te breed is en u precies één ding wilt toekennen.

Een machtiging om iets te wijzigen of te verwijderen reikt alleen tot wat u ook mag lezen, dus geef de bijpassende leesmachtiging mee: `EditProjectIncident` wijzigt geen enkel incident zonder `ReadProjectIncident`. Een record dat via een ander record wordt gelezen, zoals de notitie bij een incident, heeft ook een machtiging nodig om dat andere record te lezen: `ReadIncidentInternalNote` bereikt geen enkele notitie zonder een machtiging om incidenten te lezen, en `CreateIncidentInternalNote` voegt alleen een notitie toe aan een incident dat u mag lezen. De rollen bevatten beide al.

Dit zijn ook de sleutels die u gebruikt bij het aanmaken van API-sleutels, en die de API en de Terraform-provider verwachten.

De volledige lijst staat in de [Machtigingsreferentie](/docs/permissions/reference).

### Aangepaste rollen

Een aangepaste rol is een set machtigingen die u één keer een naam geeft en aan teams en API-sleutels geeft: bijvoorbeeld een "Incidentbehandelaar" met `IncidentMember`, `AlertMember` en `OnCallViewer`, of een "Teamleider". Elk team en elke sleutel die u de rol geeft, krijgt dezelfde machtigingen, en u wijzigt ze voor allemaal op één plek. Op OneUptime Cloud vragen aangepaste rollen het Scale-abonnement, net als het wijzigen van de machtigingen van een team. Zelf gehost horen ze bij de Enterprise Edition: in de Community Edition blijven de rollen die uw teams en API-sleutels al hebben gelden, en kunnen ze van een team of sleutel worden afgenomen of worden verwijderd, maar niet worden aangemaakt of gewijzigd.

:::steps
1. Open **Teams** in het menu **Producten**, onder **Instellingen**. Klap **Instellingen** open in het zijmenu, kies **Rollen** en klik op **Aangepaste rol aanmaken**.
2. Typ de **Naam** en kies onder **Machtigingen** de ingebouwde rollen die ze bundelt, voor elke resource in het project. De beschrijving staat onder **Meer velden**.
3. Maak de rol aan. Ze opent op haar pagina, waar **Rol toevoegen** nog een ingebouwde rol toevoegt en **Machtiging toevoegen** (in het menu **⋯** van de kaart) één machtiging, elk met een bereik en labels, zoals bij een team.
4. Klik op **Aan een team geven** onder **Teams met deze rol**, of op **Aan een API-sleutel geven** onder **API-sleutels met deze rol**. De pagina **Machtigingen** van een team en de pagina van een API-sleutel hebben ook **Aangepaste rol toevoegen**, onder **Meer instellingen**, en **Team maken** en **API-sleutel aanmaken** bieden onder **Toegang** de aangepaste rollen aan die u zou kunnen geven.
:::

- De leden van een team krijgen elke machtiging van zijn aangepaste rollen, met hetzelfde bereik en dezelfde labels, precies alsof het team ze zelf had. Een blokkering op het team wint nog steeds.
- Een rol blijft verbonden met de teams en API-sleutels die haar hebben: een wijziging bereikt ze allemaal meteen, en de pagina van de rol zegt om hoeveel teams, personen en sleutels het gaat. Ze bereikt ook de workflows die met haar draaien, die de pagina van de rol opsomt onder **Workflows die als deze rol draaien**. **Verwijderen** neemt de rol van één team of sleutel weg. De rol zelf verwijderen neemt haar machtigingen weg bij elk team en elke sleutel die haar heeft; ze houden al het andere dat ze hebben. Workflows die met de rol draaien, zouden stoppen, dus het verwijderen ervan somt ze op en vraagt waarmee ze voortaan draaien: de standaardmachtigingen of een andere rol die u een team zou kunnen geven. Wie geen workflows mag bewerken, kan haar pas verwijderen als ze zijn gewijzigd.
- U kunt in een rol, en als rol aan een team of een API-sleutel, alleen geven wat u het ook rechtstreeks zou kunnen geven: een rol met een machtiging die u niet met hetzelfde of een ruimer bereik hebt, of waarvan een blokkering u een deel ontneemt, wordt geweigerd, en de weigering noemt de machtiging en de blokkering. Een rol bevat nooit `ProjectOwner`, en **Owners** en **Admin** krijgen er nooit een.
- De pagina **Machtigingen** van een team en de pagina van een API-sleutel tonen hun aangepaste rollen onder **Meer instellingen**, na hun eigen machtigingen; de ingeklapte kop zegt hoeveel ze er hebben. Wat een rol geeft, wijzigt u op de pagina van de rol, niet op die van het team of de sleutel.
- Een API-sleutel krijgt elke machtiging van zijn aangepaste rollen, met dezelfde labels, alsof de sleutel ze zelf had, en een blokkering op de sleutel wint nog steeds. Een machtiging die de rol beperkt tot wat iemand bezit, geeft een sleutel niets: een sleutel bezit niets.
- De ingebouwde rollen staan onder **Ingebouwde rollen**, onderaan de pagina **Rollen**.

### Toestaan en blokkeren

Elk team heeft twee lijsten:

- **Machtigingen** (toestaan) — wat dit team mag doen.
- **Machtigingen blokkeren** — wat dit team nooit mag doen, ongeacht welke toestaanregel ook.

Beide staan op de pagina **Machtigingen** van het team. Weinig teams hebben een blokkade nodig, dus de geblokkeerde machtigingen zijn ingeklapt onder **Meer instellingen** onderaan de pagina.

> [!WARNING]
> **Blokkeren wint altijd.** Een blokkaderegel zonder labels neemt dat vermogen helemaal weg voor het team. Een blokkaderegel met labels neemt het alleen weg voor resources met die labels — handig voor "dit team mag monitoren bewerken, behalve de monitoren met het label Production". Een uitvoering van een runbook draagt geen labels, dus voor het starten en verder brengen van uitvoeringen tellen de labels van het runbook.

Een machtiging kan niet tegelijk in beide lijsten beperkingslabels dragen; OneUptime weigert de tweede met een uitleg.

De toegestane regels van een gebruiker tellen op over al zijn teams, maar een blokkade geldt voor alles wat de gebruiker doet: een blokkade zonder labels in één team neemt het vermogen weg, ook waar een ander team het toestaat, en een blokkaderegel kent nooit iets toe. Heeft iemand minder toegang dan u verwacht, zoek dan in elk van zijn teams naar een blokkade; heeft hij meer, zoek dan in elk team naar een toestemming.

### Een status wijzigen

Een incident, een waarschuwing, een waarschuwings- of incidentepisode en een onderhoudsgebeurtenis wijzigen hun status, en een monitor zijn status, met een nieuwe rij op hun statustijdlijn. **Bevestigen**, **Oplossen**, **Status wijzigen**, de pagina **Statustijdlijn**, de API en workflows voegen er allemaal een toe. Dat vraagt de aanmaakmachtiging van die tijdlijn, samen met een machtiging om het record te lezen dat ze wijzigt:

| Om de status te wijzigen van | Is nodig |
| --- | --- |
| Een incident | **Create Incident State Timeline** |
| Een waarschuwing | **Create Alert State Timeline** |
| Een waarschuwingsepisode | **Create Alert Episode State Timeline** |
| Een incidentepisode | **Create Incident Episode State Timeline** |
| Een onderhoudsgebeurtenis | **Create Scheduled Maintenance State Timeline** |
| Een monitor (zijn status) | **Create Monitor Status Timeline** |

Het record krijgt daarna de nieuwe status van OneUptime zelf, met wat erbij hoort, zoals wanneer een episode is opgelost of wanneer een onderhoudsgebeurtenis haar abonnees weer herinnert. Een wijziging vraagt dus niet ook een machtiging om het record te bewerken: een aangepaste rol met **Create Incident State Timeline** maar zonder **Edit Incident** wijzigt de status van een incident. Wilt u een team ervan weerhouden statussen te wijzigen, blokkeer dan de aanmaakmachtiging van de tijdlijn; een blokkade op **Edit Incident** laat statuswijzigingen met rust. Labels, eigenaren en privérecords beperken de aanmaakmachtiging van de tijdlijn zoals ze elke andere beperken, via het record waarvan ze de status wijzigt: zie de bereikregels hieronder.

Alleen de status wordt voor u geschreven. Een notitie die met een wijziging wordt geplaatst, wordt namens u geplaatst en vraagt de eigen machtiging van de notitie, zoals beschreven in [Abonnees van de statuspagina een statuswijziging laten weten](/docs/incidents/states-and-severities#statuspagina-abonnees-informeren-over-een-statuswijziging). De waarschuwingen van een incident bevestigen terwijl u het meldt, vraagt hetzelfde als elk ervan op zijn eigen pagina bevestigen: **Create Alert State Timeline**, beperkt via elke waarschuwing, en geen **Edit Alert**. Zie [De waarschuwingen bevestigen terwijl u meldt](/docs/incidents/linked-alerts#de-waarschuwingen-bevestigen-terwijl-je-meldt).

## Bereik: hoe ver een toegestane machtiging reikt

Elke toegestane machtiging wordt toegekend met een bereik: wanneer u haar toevoegt, staat **Bereik** onder **Meer velden** en begint het op het eerste van deze antwoorden:

| Bereik | Betekenis |
| --- | --- |
| Alle resources in het project | De standaard, en wat de meeste teams nodig hebben. De machtiging geldt voor elke passende resource. |
| Alleen resources die van hen zijn | De machtiging geldt alleen voor resources die van de handelende persoon zijn of van het team waaraan ze is gegeven, niet voor resources die alleen van een ander team van die persoon zijn. |
| Alleen resources met bepaalde labels | De machtiging geldt alleen voor resources die minstens één van de gekozen labels dragen. |

Een rol krijgt alle drie de antwoorden aangeboden. Een losse machtiging, toegevoegd met **Machtiging toevoegen**, krijgt overal een bereik aangeboden waar een bereik haar beperkt, met alleen de antwoorden die dat doen: **Create Workflow** kan worden beperkt tot de workflows die een team bezit, of tot enkele labels, net als **Edit Workflow**, terwijl een machtiging op iets dat iedereen deelt, zoals **Create Label**, geen bereik aanbiedt, omdat geen enkel bereik haar zou beperken. De losse machtiging van een API-sleutel neemt labels overal waar labels haar beperken. Een blokkade is nooit beperkt tot eigen resources: ze neemt een machtiging overal weg of, met labels, van de resources die ze dragen.

**Eigen** is de eenvoudigste manier om een model "jullie zorgen voor je eigen diensten" op te zetten: geef een team `MonitorAdmin` met bereik Eigen en maak dat team eigenaar van de monitoren waarvoor het verantwoordelijk is. Het beperkt elke resource die eigenaren kan hebben — monitoren, incidenten, dashboards, diensten, monitorgroepen, bereikbaarheidsroosters en dergelijke — en wat erbij hoort, zoals de lagen van een rooster. Sondes, Runners, AI-agenten, bereikbaarheidsroosters, netwerklocaties en incident- en onderhoudssjablonen zijn waarmee andere resources worden ingericht, dus een machtiging met bereik Eigen leest ze nog steeds allemaal en u kunt er elk van kiezen; ze wijzigt en verwijdert alleen die waarvan u of uw teams eigenaar zijn. De sleutel van een Runner, waarmee wie hem heeft als die Runner kan optreden, is alleen te zien bij de Runners waarvan u of uw teams eigenaar zijn. Projectconfiguratie (incidentstatussen, labels) heeft geen eigenaar, dus daar gedraagt een rol met bereik Eigen zich normaal. Ook de eigen pagina's van Data Observability houden zich aan uw bereik: het **Overzicht**, **Problemen** en het getal naast **Overzicht** tellen en tonen alleen de tabellen, controles en pipelines die u mag lezen, en een actie op één tabel of controle, zoals **Nu uitvoeren**, bereikt alleen een tabel of controle die u mag lezen of wijzigen.

De machtiging met bereik Eigen van een team reikt tot wat van dat team is, niet tot wat van de andere teams van de persoon is. Iemand in twee teams, het ene met `IncidentMember` met bereik Eigen en het andere met `Viewer` met bereik Eigen, wijzigt de incidenten die van het eerste team zijn en die van zichzelf, en bekijkt de incidenten die van het tweede team zijn alleen. Een machtiging met bereik Eigen voegt ook alleen eigenaren toe aan resources die van de persoon zijn of van het team waaraan ze is gegeven, dus het eerste team kan geen eigenaar worden van de incidenten van het tweede team om dit te omzeilen. De machtiging met bereik Eigen van een aangepaste rol reikt tot wat van elk team is dat de rol heeft gekregen.

**Labels** is de handmatigere versie van hetzelfde idee: tag resources en ken dan machtigingen toe die tot die tags zijn beperkt.

Een gegeven dat alleen lezen wie een resource mag wijzigen, zoals de geheime sleutels van een monitor, de sleutel van een Runner, de webhook-URL van een workflow of de SNMP-inloggegevens van een netwerkapparaat, volgt ook de labels. Met `Viewer` voor het hele project en `ProjectMember` beperkt tot het label Production opent u elke monitor, en ziet u de geheime sleutels alleen van de monitoren met het label Production. Een filter op zo'n gegeven bereikt alleen de resources waar u het mag zien, en sorteren erop wordt geweigerd: een lijst biedt niet aan erop te sorteren, en de (i) naast de naam ervan zegt waarom. In een bewerkingsformulier is zo'n gegeven dat u bij deze resource niet mag zien eerst leeg, en laat u het leeg, dan blijft wat is opgeslagen behouden. Hetzelfde geldt wanneer OneUptime resources uit al uw projecten toont, elk project volgens uw machtigingen daar, en wanneer een gegeven via een andere resource wordt gelezen, zoals het rapport dat een sonde over de eigen SNMP-trapontvanger bijhoudt en dat het **Overzicht** van een netwerkapparaat toont: u ziet het alleen waar uw machtiging om het te lezen reikt.

**Een detail van de ene resource dat op een andere wordt getoond, volgt de machtigingen van de eerste.** De gevoeligheid, blootstelling en risicoscore van een gegevensopslag, die de tabellen, problemen, bevindingen, toegangen en scans ervan tonen, worden alleen gelezen waar u ze op de gegevensopslag zelf mag lezen: met een machtiging die tot enkele labels is beperkt, bij de gegevensopslagen die er een van hebben; met het bereik Eigen, bij de gegevensopslagen waarvan u of uw teams eigenaar zijn; en nooit bij een gegevensopslag met een label dat een blokkade wegneemt. Hetzelfde geldt voor elk zulk detail, zoals de aantallen van een scan bij de bevindingen die hij heeft gecontroleerd, de ID van een cloud-account bij de gegevensopslagen ervan, en de status van een playbook-uitvoering bij de blokkeringen die ze heeft gemaakt, die u alleen leest wanneer u de beveiligingszaak mag lezen waarvoor ze liep. Elders blijft het detail leeg en wordt het nooit getoond als iets wat het niet is. Een lijst filteren op zo'n detail, zoals tabellen op de risicoscore van hun gegevensopslag, vindt alleen de resources waar u het mag lezen, en sorteren erop wordt geweigerd zolang de lijst er een bevat waar u dat niet mag.

**Het Dashboard vergrendelt wat uw machtiging niet bereikt, en zegt waarom.** Bij een resource daarbuiten zijn **Bewerken** en **Verwijderen** vergrendeld en zeggen ze tot welke labels uw machtiging beperkt is, dat ze beperkt is tot de resources waarvan u of uw teams eigenaar zijn, of beide. Hetzelfde geldt voor wat bij de resource hoort, zoals de eigenaren: bij een monitor buiten uw labels, of een waarvan u noch uw teams eigenaar zijn wanneer uw machtiging het bereik Eigen heeft, is **Eigenaar toevoegen** vergrendeld en kunnen eigenaren niet worden verwijderd. Wat bij een monitor hoort maar ook een andere resource met eigen labels noemt, zoals de sondes die hem controleren, of de monitoren van een statuspagina, wordt vergrendeld op grond van de labels van beide: een machtiging die tot labels is beperkt, bereikt het via elk van beide, en een blokkade met labels neemt het via elk van beide weg. Zo is **Verwijderen** bij een sonde vergrendeld wanneer noch de monitor noch de sonde een label heeft waartoe uw machtiging beperkt is, met die reden erbij, en wanneer een van beide een label heeft dat een blokkade wegneemt, met welk label erbij. Over het toevoegen beslist OneUptime wanneer u opslaat, omdat de sonde in het formulier wordt gekozen, en zo ook over een rij die een resource noemt die u niet mag lezen. Om te weten of u eigenaar bent van een resource, vraagt de pagina ervan OneUptime één keer wie de eigenaar is, en biedt de knoppen waarover het antwoord beslist pas aan zodra het er is; een lijst vraagt het één keer voor de rijen op het scherm. Lijsten vergrendelen elke rij op dezelfde manier, en bij het verwijderen van meerdere rijen tegelijk worden de rijen die u niet mag verwijderen overgeslagen, met de reden erbij.

**Handelen op het hele project vraagt een machtiging die het bereikt.** **Nu uitvoeren** van een regel past de regel toe op elke resource van het project, en de regels voor sitetoewijzing, apparaatlabels en automatische import van een netwerk op elk netwerkapparaat of elke scan, dus dat vraagt machtigingen met een bereik over alle resources in het project: een machtiging die tot labels of eigen resources is beperkt, is niet genoeg, en een blokkade met labels op de resources die een run wijzigt, weigert de run, omdat die ook de resources met die labels zou wijzigen. Een globale gebruikersoverschrijving geldt voor elk bereikbaarheidsbeleid, dus het toevoegen of verwijderen ervan vraagt op dezelfde manier de machtiging voor overschrijvingen met een bereik over alle resources in het project; een team met een bereik over wat het bezit, of over enkele labels, voegt overschrijvingen toe aan die roosters en dat beleid. Zie [Wie overschrijvingen mag toevoegen](/docs/on-call/user-overrides#wie-overschrijvingen-mag-toevoegen). Een feestdagenagenda wordt door het hele project gedeeld, dus het maken, bewerken of verwijderen ervan, of van een feestdag erin, vraagt ook de machtiging voor bereikbaarheidsroosters met een bereik over alle resources in het project; een team met een kleiner bereik kiest nog steeds een agenda voor de lagen van de eigen roosters. Zie [Feestdagen](/docs/on-call/schedules#feestdagen).

Sommige rollen zijn per definitie projectbreed en bieden helemaal geen bereik, omdat beperken zinloos zou zijn — "Factureringsbeheerder, maar alleen voor de facturatie die van mij is" beschrijft niets:

{{PERMISSION_SCOPE_EXEMPT_ROLES}}

## Eigenaren

Een eigenaar is een gebruiker of een team dat aan één specifieke resource is gekoppeld. De meeste resources die iets voorstellen wat u beheert — monitoren, incidenten, waarschuwingen, onderhoudsgebeurtenissen, bereikbaarheidsbeleid, dashboards, diensten, statuspagina's, workflows, runbooks en SLO's — hebben een tabblad **Eigenaren**.

Eigenaren hebben twee taken:

1. **Melding.** Eigenaren zijn degenen die OneUptime inlicht wanneer er iets met de resource gebeurt — een monitor valt uit, een incident wordt aangemaakt, een SLO begint zijn foutbudget op te branden.
2. **Toegang, als u daarom vraagt.** Eigendom is waartegen het machtigingsbereik `Owned` (Eigen) wordt opgelost. Een gebruiker past als hij persoonlijk eigenaar is, of als een van zijn teams eigenaar is.

Eigendom op zich verleent niets. Eigenaar van een monitor zijn geeft geen bewerkrecht, tenzij een van uw teams ook een monitormachtiging heeft. Eigendom perkt toegang in; het verruimt die nooit.

Wie eigenaar is van een resource, wordt gelezen via die resource. De eigenaren van een monitor of van een andere resource worden alleen weergegeven, gelezen, toegevoegd en verwijderd door iemand die die resource mag lezen, en een machtiging voor alleen eigenaren bereikt de eigenaren van geen enkele resource die u niet mag lezen. Ook het toevoegen en verwijderen van eigenaren houdt zich aan het bereik van de machtiging die het toestaat: met het bereik `Owned` bereikt die alleen de resources waarvan u of een van uw teams al eigenaar is, hoeveel meer u ook mag lezen, dus dat u een monitor mag lezen, laat u niet uzelf tot eigenaar ervan maken. Een eigenaar wordt toegevoegd of verwijderd, maar nooit naar een andere resource verplaatst.

### Eigenaren van teams

Ook een team heeft eigenaren: de personen en teams die voor het team zorgen. Ze staan op de pagina van het team en in de teamlijst, en worden toegevoegd en verwijderd met **Edit Team**. De teams **Owners** en **Admin**, die bij elk project horen, hebben er geen. Om eigenaren van meerdere teams tegelijk toe te voegen of te verwijderen, selecteer je ze in de teamlijst en kies je **Eigenaar toevoegen** of **Eigenaar verwijderen** onder **Bulkacties**; **Owners** en **Admin** worden overgeslagen.

Zes teammachtigingen kunnen worden beperkt tot bereik Eigen: **Create Team**, **Edit Team**, **Delete Team**, **Invite New Members**, **Remove Team Members** en **Edit Team Permissions**. Met bereik Eigen reikt elke machtiging alleen tot de teams die van u zijn, of van het team waaraan ze is gegeven, met hun leden, machtigingen, aangepaste rollen en compliance-instellingen. Wie een team aanmaakt met **Create Team** met bereik Eigen, wordt de eerste eigenaar ervan. Het lezen van teams wordt nooit ingeperkt: een team wordt overal gekozen als eigenaar, als dienstdoende en als ontvanger, dus iedereen die teams mag lezen, ziet elk team, wie erin zit en wat het mag.

Er zijn twee manieren om mensen voor hun eigen teams te laten zorgen. Maak een team eigenaar van zichzelf en geef het **Invite New Members** en **Remove Team Members** met bereik Eigen: de leden nodigen dan mensen uit voor het team en verwijderen ze. Of voeg mensen toe als eigenaren van hun teams en geef het team **Members** dezelfde twee machtigingen met bereik Eigen: elke persoon zorgt dan voor de teams waarvan die persoon eigenaar is. Iemand uitnodigen geeft die persoon de machtigingen van het team, en u kunt alleen machtigingen doorgeven die u zelf hebt: een lid van een team heeft de machtigingen ervan via het team, en kan er dus mensen voor uitnodigen, tenzij een blokkering dat lid een deel van die machtigingen ontneemt.

**Edit Team Permissions** met bereik Eigen geeft machtigingen en aangepaste rollen alleen aan de teams die het bereikt, en neemt ze alleen daar weg; zoals overal kunt u alleen geven wat u zelf hebt en wat geen blokkering u ontneemt. Het wijzigt nooit een aangepaste rol zelf: een aangepaste rol kan aan elk team worden gegeven, dus voor het wijzigen ervan is **Edit Team Permissions** voor het hele project nodig.

## Labels

Labels zijn projectbrede tags die u aan resources hangt. Ze dienen twee doelen: filteren en groeperen in het dashboard, en machtigingen beperken zoals hierboven beschreven.

Aan een labelbeperking is voldaan als de resource **minstens één** van de labels van de machtiging draagt. Een resource zonder labels voldoet aan geen enkele labelbeperkte machtiging.

Een record zonder eigen labels, zoals de notitie bij een incident, een aankondiging op een statuspagina of een AI-inzicht over een service of een host, draagt de labels van de records waar het bij hoort of over gaat. Een machtiging die tot labels is beperkt bereikt het als een van die records een van haar labels draagt, en een blokkade met labels neemt het weg als een van hen een geblokkeerd label draagt, bij lezen, wijzigen en verwijderen gelijk. Een record dat over geen van hen gaat, zoals een AI-inzicht over het project als geheel, hoort bij het project: een labelbeperking beperkt het niet, en een blokkade met labels neemt het niet weg. De labels van een verwijderde statuspagina blijven op haar aankondigingen staan: een blokkade met een van die labels neemt ze nog steeds weg, ook nadat ze op andere pagina's zijn gezet. Een AI-inzicht dat niet zegt waar het over gaat, wordt alleen gelezen door mensen die alle inzichten mogen lezen.

Waar u het vindt: **Projectinstellingen > Basis > Labels**. De kleur van een nieuw label is al gekozen wanneer zijn formulier opent, een kleur die de labels op de pagina nog niet gebruiken; kies een andere als u wilt. Op OneUptime Cloud vraagt het aanmaken en wijzigen van labels het Growth-abonnement.

## Telemetrie

Logs, traces, metrics, uitzonderingen, profielen en sessieherhalingen horen bij de resource die ze verstuurde: een dienst, een host, een Kubernetes-cluster, een monitor, een RUM-applicatie en dergelijke. Een telemetriemachtiging leest zo ver als haar bereik reikt:

- **Alle resources** leest de telemetrie van elke resource in het project.
- **Eigen** leest de telemetrie van de resources die u of een van uw teams bezit, en telemetrie die geen resource noemt.
- **Labels** leest de telemetrie van de resources die een van de labels van de machtiging dragen.

Een blokkade met labels op een telemetriemachtiging laat de telemetrie weg van de resources die die labels dragen, wat u verder ook hebt. Dat geldt overal waar telemetrie wordt gelezen: de verkenners met hun grafieken, filters en attribuutlijsten, exports, sessieherhalingen en wat de AI-assistent voor u leest. Dat geldt ook nadat een resource is verwijderd, zolang de telemetrie ervan wordt bewaard. Eigen en Labels lezen de telemetrie van een verwijderde resource niet meer. De lijst met metricnamen toont de metrics die een dienst meldt die u mag lezen, en de metrics die geen enkele dienst meldt, zoals host- en clustermetrics. Mag u ook de telemetrie van andere soorten resources lezen, zoals hosts of clusters, dan toont de lijst alle metricnamen.

Het verwijderen van telemetrie blijft bij dezelfde resources: een verwijdering bereikt de rijen van de resources die zowel uw toestemming om het signaal te lezen als uw toestemming om het te verwijderen bereiken, min de resources die een blokkade met labels op een van beide weghaalt, en gebeurt in één project tegelijk.

Monitorlogs, SLO-geschiedenis, netwerkstromen en Kubernetes-kostenverdelingen worden op dezelfde manier gelezen, via de monitor, de SLO, het netwerkapparaat of het cluster waar ze bij horen: Eigen en Labels bereiken de rijen van de records die u mag lezen, en een blokkade met labels laat de rijen weg van de records die die labels dragen. Het auditlogboek en de threat-intelligence-indicatoren worden projectbreed gelezen door wie ze mag lezen.

## API-sleutels

API-sleutels krijgen machtigingen rechtstreeks, op de sleutel zelf, of via de aangepaste rollen die ze krijgen — ze horen niet bij teams en worden niet beïnvloed door teamlidmaatschap.

- Ken dezelfde granulaire machtigingen, rollen en aangepaste rollen toe die u een team zou geven.
- Sleutels ondersteunen **geblokkeerde machtigingen** en **labelbeperkingen**, net als teams.
- Sleutels ondersteunen het bereik Eigen **niet**. Eigendom wordt opgelost tegen een gebruiker, en een sleutel is geen gebruiker, dus geef sleutels de toegang die ze nodig hebben expliciet. Een machtiging van een aangepaste rol met het bereik Eigen geeft een sleutel niets.

**Een sleutel aanmaken** vraagt om een naam en zijn **Toegang**:

| Toegang | Wat de sleutel mag doen |
| --- | --- |
| Projectbeheerder | Alles in het project aanmaken, wijzigen en verwijderen, de instellingen inbegrepen. Niet de facturatie, en niet het project verwijderen. |
| Projectlid | Monitoren, incidenten, statuspagina's en de andere resources van het project aanmaken, wijzigen en verwijderen, zoals een projectlid dat kan. |
| Kijker | Alles in het project lezen en niets wijzigen. |
| Een aangepaste rol | Alles wat de rol toestaat, behalve wat de rol beperkt tot resources die iemand bezit. Vermeld als uw project er een heeft die u zou kunnen geven. |
| Machtigingen later kiezen | Nog niets. Bij het begin gekozen. |

:::steps
1. Open **Projectinstellingen > Geavanceerd > API-sleutels** en klik op **API-sleutel aanmaken**. Op OneUptime Cloud vragen API-sleutels het Growth-abonnement.
2. Typ de **Naam** van de sleutel en kies zijn **Toegang**. De beschrijving en de vervaldatum staan onder **Meer velden**; een sleutel verloopt een jaar na de dag waarop hij is aangemaakt, tenzij u een andere datum kiest, en het ingeklapte deel zegt dat.
3. Maak de sleutel aan. OneUptime toont hem één keer, in een dialoogvenster: kopieer hem daar. Daarna opent zijn pagina.
:::

De rol die u kiest, wordt de eerste machtiging van de sleutel zodra de sleutel bestaat, precies alsof u hem op de pagina van de sleutel had toegevoegd. U krijgt alleen de rollen aangeboden die u zelf hebt — een sleutel kan nooit meer krijgen dan de persoon die hem geeft heeft — en wie sleutels mag aanmaken maar niet mag wijzigen wat ze kunnen, wordt niets gevraagd.

Op de pagina van een sleutel toont **Aangepaste rollen**, onder **Meer instellingen**, de aangepaste rollen van de sleutel zodra uw project er een heeft, en geeft **Aangepaste rol toevoegen** hem er nog een. **Rol toevoegen** voegt een rol toe uit dezelfde lijst die het tabblad Machtigingen van een team aanbiedt, en **Machtiging toevoegen** (in het menu **⋯** van de kaart) voegt één granulaire machtiging toe. **Machtigingen blokkeren** staat onder **Meer instellingen** onderaan de pagina, waarvan de ingeklapte kop toont hoeveel de sleutel er heeft.

> [!TIP]
> Geef elke integratie een eigen sleutel met de smalste set machtigingen die werkt, zodat u er een kunt intrekken zonder de andere te storen.

## Hoe OneUptime bepaalt of een verzoek is toegestaan

Voor een aangemelde gebruiker, in volgorde:

```mermaid title="Hoe over een verzoek wordt beslist"
flowchart TB
    Request["Een verzoek"]
    Teams["Uw teams in dit project<br/>(alleen geaccepteerde uitnodigingen)"]
    Block{"Een blokkade zonder labels<br/>op deze bewerking?"}
    Allow{"Een machtiging<br/>die het toestaat?"}
    Scope["Beperken tot haar bereik:<br/>Alle, Eigen of Labels"]
    LabelBlocks["De records weglaten die<br/>een blokkade met labels wegneemt"]
    Read["Wijzigingen en verwijderingen beperken<br/>tot wat u mag lezen"]
    Refused["Geweigerd"]
    Allowed["Toegestaan, voor de<br/>overgebleven records"]
    Request --> Teams --> Block
    Block -->|"ja"| Refused
    Block -->|"nee"| Allow
    Allow -->|"nee"| Refused
    Allow -->|"ja"| Scope --> LabelBlocks --> Read --> Allowed
```

1. Zoek de teams waartoe de gebruiker in dit project behoort, waarbij alleen geaccepteerde uitnodigingen meetellen. Een verzoek bereikt alleen de records van dit project: een record van een ander project, genoemd met zijn id of in een filter, wordt behandeld alsof het niet bestaat.
2. Verzamel elke machtigingsregel van die teams — toestaan en blokkeren, elk met labels en bereik.
3. Controleer eerst de blokkadelijst. Een blokkade zonder labels op een machtiging die de doeltabel voor deze bewerking accepteert, wijst het verzoek meteen af, in welk team die ook staat.
4. Controleer de toestaanlijst. Het verzoek heeft minstens één machtiging nodig die de doeltabel voor deze bewerking accepteert. Bij een operationele resource — een monitor, een incident, een dashboard en dergelijke — telt ook de bijpassende machtiging **All Operational Resources** (Create, Read, Edit of Delete), tenzij die zelf geblokkeerd is.
5. Pas het bereik toe. Toekenningen met bereik Eigen beperken de query tot resources in eigendom; die met labels beperken tot passende labels. Is een andere toekenning voor dezelfde bewerking breder, dan wint de bredere. Een toekenning met bereik Eigen en een toekenning met labels voor dezelfde bewerking, bijvoorbeeld op twee teams, bereiken hun resources samen: de resources die een van de labels dragen en de resources die jij of het team van de toekenning met bereik Eigen bezit. Een record zonder eigen labels, zoals een notitie bij een incident, past bij een toekenning met labels als een van de records waar het bij hoort een van de labels van de toekenning draagt. Records die via zo'n record worden gelezen, volgen het: de notities van een beveiligingszaak worden bereikt als het incident dat de zaak noemt een van de labels van de toekenning draagt. Een **All Operational Resources**-toestemming die tot labels is beperkt, beperkt op dezelfde manier: ze bereikt de operationele resources die een van haar labels dragen, zoals de eigen toestemming van de resource met dezelfde labels zou doen. Een aanmaak wordt op dezelfde manier beperkt: een tot labels beperkte toestemming om statuspagina's aan te maken maakt alleen statuspagina's aan die een van haar labels dragen, en een tot labels beperkte toestemming om notities bij incidenten aan te maken voegt alleen notities toe aan incidenten die er een dragen, tenzij een andere toestemming voor de aanmaak het hele project bereikt; een aanmaak daarbuiten wordt geweigerd met een foutmelding die de toegestane labels noemt. Een toestemming om aan te maken met het bereik Eigen maakt een resource met eigen eigenaren, zoals een monitor of een statuspagina, alleen aan voor een persoon, die er eigenaar van wordt, en een notitie alleen bij een incident waarvan u of een van uw teams eigenaar is. Een wijziging van de labels die een record draagt, wordt op dezelfde manier beperkt: met een tot labels beperkte toestemming om het te wijzigen houdt het record er ten minste één van, tenzij een andere toestemming om het te wijzigen het hele project bereikt, en een wijziging die het laatste ervan weghaalt, wordt geweigerd met een foutmelding die de toegestane labels noemt. Als uw toestemming om een soort record aan te maken alleen bereikt wat van u is, wordt u eigenaar van wat u aanmaakt voordat er iets anders mee gebeurt, en lukt dat niet, dan wordt de aanmaak geweigerd en blijft er niets achter. Een privé-incident, -waarschuwing of -episode wordt verder ingeperkt: alleen de machtigingen van de teams die eigenaar ervan zijn bereiken het, naast elke machtiging van een persoon die als eigenaar is genoemd. Zie [Privé-incidenten, -waarschuwingen en -episodes](/docs/permissions/index#privé-incidenten-waarschuwingen-en-episodes).
6. Pas labelblokkades toe. Een blokkade met labels wijst het verzoek af als de doelresource er één draagt. Een blokkade met labels op een **All Operational Resources**-toestemming haalt de resources met die labels weg uit wat die toestemming toekent. Heeft een record geen eigen labels, zoals een notitie bij een incident of een aankondiging op een statuspagina, dan laat een blokkade met labels het record weg bij lezen, wijzigen en verwijderen als een record waar het bij hoort een van die labels draagt. Een lijst met records uit al uw projecten tegelijk, zoals de incidenten op uw startpagina, beperkt de records van elk project met uw blokkades en toekenningen in dat project. Een blokkade met labels op een toestemming om aan te maken weigert een nieuw record dat een van haar labels draagt of, als het geen eigen labels heeft, hoort bij een record dat er een draagt. Een blokkade met labels op een toestemming om te wijzigen voorkomt dat u een record een van haar labels geeft of, als het geen eigen labels heeft, het laat verwijzen naar een record dat er een draagt.
7. Beperk wijzigingen en verwijderingen tot wat u mag lezen. Een wijziging of verwijdering wordt beperkt door uw leestoestemmingen en door de toestemming voor de wijziging: een record dat u niet mag lezen — buiten uw labels of eigenaren, of met een label dat een blokkade op lezen wegneemt — mag u ook niet wijzigen of verwijderen, en een blokkade zonder labels op het lezen van een soort record neemt ook het wijzigen en verwijderen ervan weg. Een record dat via een ander record wordt gelezen, zoals een notitie bij een incident of een aankondiging op een statuspagina, wordt alleen bereikt via een record dat u mag lezen: zonder toestemming om incidenten te lezen bereikt een toestemming voor notities geen enkele notitie, een blokkade met labels op het lezen van incidenten laat de notities weg van de incidenten die ze dragen, en heeft uw toestemming om incidenten te lezen het bereik Eigen, dan bereikt een toestemming voor notities alleen de notities van de incidenten waarvan u of een van uw teams eigenaar is. Zo'n record wordt ook alleen aangemaakt onder een record dat u mag lezen: een notitie alleen bij een incident dat u mag lezen, en een aankondiging alleen op statuspagina's die u mag lezen, elk daarvan; een record noemen dat u niet mag lezen, wordt geweigerd alsof het niet bestaat. Met een toestemming met het bereik Eigen komt een aankondiging alleen op statuspagina's waarvan u of een van uw teams eigenaar is, elk daarvan. Met zo'n toestemming moet een link tussen twee netwerkapparaten of twee locaties minstens één uiteinde hebben waarvan u of een van uw teams eigenaar is. Een wijziging volgt dezelfde regel: een record dat onder een ander wordt verplaatst, zoals een aankondiging die op een andere statuspagina komt, gaat alleen onder een record dat u mag lezen, en waar het al onder valt, blijft zoals het is. De records die een aanmaak of een wijziging opsomt, zoals de monitoren van een incident of de services van een waarschuwing, houden zich aan uw toestemming om ze te lezen als u die hebt, en altijd aan een blokkade met labels op het lezen ervan: een record daarbuiten wordt geweigerd alsof het niet bestaat, terwijl een record dat al in de lijst staat, blijft. Het ene record dat een aanmaak of een wijziging in een eigen veld noemt, zoals de monitor van een waarschuwing of de monitor die een statuspagina toont, volgt dezelfde regel, en dat geldt ook voor de records die een template invult, zoals de monitoren en statuspagina's die een incidenttemplate toevoegt aan een incident dat ermee wordt gemeld; de globale sondes en AI-agents van OneUptime blijven open voor elk project. Een wijziging of verwijdering van één record, genoemd bij zijn ID, die niets bereikt, krijgt hetzelfde antwoord als een record dat niet bestaat (`404`) wanneer u het niet mag lezen, en wordt geweigerd wanneer u het wel mag lezen maar niet mag wijzigen. Het lezen van één record bij zijn ID krijgt op dezelfde manier `404` als antwoord wanneer het record niet bestaat of u het niet mag lezen.

Elk veld van een record wordt gelezen met de eigen leesmachtiging van dat record: een machtiging voor een ander soort record opent het nooit. Sommige velden zijn bewust beperkter. Geheimen worden alleen gelezen door wie het record mag bewerken of beheren waar ze bij horen, zoals de sleutels voor inkomende verzoeken en inkomende e-mail van een monitor en zijn serveragentsleutel, of de webhook- en e-mailsleutels van een workflow. De opname van een sessieherhaling bekijken vraagt **Watch Session Replays**, niet alleen **List Session Replays**. Telemetrie wordt per signaal gelezen: **Read Logs** leest logs, **Read Traces** leest traces en **Read Metrics** leest metrics, metriekgrafieken inbegrepen.

Velden volgen dezelfde regel. Een blokkade zonder labels op de machtiging van een veld haalt dat veld weg, en bij een operationele resource opent de bijpassende machtiging **All Operational Resources** elk veld dat iedereen mag openen die het record mag lezen of wijzigen — maar niet een veld dat bewust beperkter is, zoals een geheime sleutel.

Een instelling met inloggegevens wordt alleen genoemd door iemand die haar mag lezen. Een aanmaak of een wijziging noemt een SMTP-server, een aanbieder voor bellen en sms, SNMP-inloggegevens, een videogesprekverbinding, een API-sleutel of een externe MCP-server — zoals de SMTP-server waarmee een statuspagina e-mail verstuurt — alleen als u dat soort instelling mag lezen; een die u niet mag lezen, wordt geweigerd alsof die niet bestaat, terwijl een record de instelling houdt die het al noemt. Bij een aanbieder voor bellen en sms zoeken naar nummers om te kopen, of de nummers weergeven die hij bezit, vraagt dezelfde leesmachtiging. Een workflowstap handelt als een Projectbeheerder, maar krijgt nooit de leesmachtiging voor een instelling met inloggegevens geleend: hij noemt er geen; dat moet iemand doen die ze mag lezen.

Dezelfde regel beslist over al het andere dat vraagt of u een machtiging heeft: acties die geen gewone lees- of schrijfactie zijn — sms-, bel- of AI-tegoed toevoegen, een factuur betalen of een meldingsregel testen — en de knoppen die OneUptime toont. Een knop die u niet mag gebruiken wordt vergrendeld getoond en zegt waarom; is een blokkade in een van uw teams de reden, dan noemt hij de geblokkeerde machtiging.

Live-updates volgen dezelfde regel. Wordt een record aangemaakt, gewijzigd of verwijderd, dan meldt OneUptime dat aan de geopende pagina's van de mensen die dat record mogen lezen, en aan niemand anders. Wat beperkt wat u mag lezen, beperkt ook uw live-updates: labels, eigenaren, een blokkade met labels, een privé-incident of het AI-gesprek van iemand anders. Neemt een wijziging u de toegang tot een record af, bijvoorbeeld doordat het privé wordt gemaakt, dan krijgen uw geopende pagina's daar ook bericht van, zodat ze het niet meer tonen. Een wijziging van uw machtigingen, een blokkade of het verlies van uw rechten als master-admin bereikt uw geopende pagina's meteen.

Live-updates eindigen ook met de aanmelding waarmee ze zijn gestart. Afmelden, uw wachtwoord wijzigen of geblokkeerd worden stopt de live-updates van uw geopende pagina's meteen. Een geopende pagina vernieuwt haar aanmelding elke 15 minuten en hervat daarna haar live-updates; lukt het vernieuwen niet, dan brengt ze u naar de aanmeldpagina. Een project dat SSO vereist, stuurt live-updates alleen naar pagina's die met SSO zijn aangemeld, net als voor al het andere.

Elke ingelogde gebruiker heeft daarnaast een kleine set automatische machtigingen voor zaken als het lezen van zijn eigen profiel en zijn eigen meldingsregels. Dat zijn geen beheerdersrechten en ze ontsluiten niemand anders' gegevens.

Opgeloste machtigingen worden per gebruiker en project gecachet en vernieuwd wanneer teamlidmaatschap of teammachtigingen wijzigen. Ziet een gebruiker een wijziging niet meteen, laat hem dan herladen.

### Privé-incidenten, -waarschuwingen en -episodes

Een incident, waarschuwing of episode die als privé is gemarkeerd, is alleen zichtbaar voor de eigenaren ervan — de personen die als eigenaar zijn genoemd en de leden van de eigenaarteams die hun uitnodiging hebben geaccepteerd — en voor de Projecteigenaren en Projectbeheerders.

Zo'n record wordt alleen gewijzigd met de machtigingen van de teams die eigenaar ervan zijn en van de personen die als eigenaar zijn genoemd. Wie als eigenaar is genoemd, handelt erop met elke machtiging die hij heeft. Ieder ander handelt erop alleen met de machtigingen van zijn teams die eigenaar ervan zijn, elk met een eigen bereik en eigen labels: de machtiging van een ander team bereikt geen privérecord waarvan dat team geen eigenaar is. Dat geldt voor alles wat er met het record en wat erbij hoort gebeurt — het bewerken, de status wijzigen, de notities, eigenaren, rollen, labels, gekoppelde waarschuwingen, episodeleden en gesprekken, en het verwijderen — vanuit het dashboard, de API, bulkacties, Slack, Microsoft Teams of OneUptime AI. De Projecteigenaren en Projectbeheerders wijzigen elk privérecord, en een API-sleutel doet dat alleen met `ProjectOwner` of `ProjectAdmin`.

| Iemand in team 1 en team 2 | Een privé-incident van team 2 | Een openbaar incident van team 2 |
| --- | --- | --- |
| Team 1 heeft `ProjectMember`, team 2 heeft `Viewer` | Bekijkt het en wijzigt niets | Wijzigt het via team 1 |
| Team 1 heeft `IncidentMember` met bereik Eigen, team 2 heeft `Viewer` | Bekijkt het en wijzigt niets | Bekijkt het en wijzigt niets |
| Team 2 heeft ook `IncidentMember` | Wijzigt het via team 2 | Wijzigt het via elk van beide teams |

Een team dat eigenaar is van privérecords maar geen machtigingen heeft, een team dat alleen mensen groepeert, laat zijn leden ze zien en geen ervan wijzigen. Op de pagina van een privérecord is een wijziging die de teams van de persoon die eigenaar zijn niet mogen maken vergrendeld, met de reden erbij. Om die toe te staan, geeft u een team dat eigenaar is de machtiging, maakt u een team met de machtiging eigenaar of maakt u de persoon eigenaar.

Wat er rond een privérecord wordt gedaan, volgt dezelfde regel: iemand erover oproepen (**Bereikbaarheidsbeleid uitvoeren**, **Nu oproepen** en oproepen vanuit Slack, Microsoft Teams, Mattermost of OneUptime AI), een runbook ervoor starten of die run verder brengen, en een correctie die OneUptime AI ervoor voorstelde goedkeuren, op proef draaien of afwijzen. Elk daarvan vraagt een eigen recht, zoals on-callbeleid oproepen of runbookuitvoeringen starten, en op een privérecord lenen alleen de teams die het bezitten dat recht uit, naast de personen die als eigenaar zijn genoemd. Iedereen anders wordt met de reden geweigerd, en er wordt niets opgeroepen, uitgevoerd of gewijzigd.

Wat er rond een privérecord wordt gedaan en verstuurd, lezen alleen zij die het record mogen lezen: de runs van on-callbeleid, de runbookruns, de correcties die ervoor zijn voorgesteld, en de logboeken van de e-mails, sms'jes, oproepen, pushmeldingen, chatberichten, webhooks en AI-verzoeken die OneUptime erover verstuurde. De mensen die erover zijn opgeroepen, zien hun oproep nog steeds.

Als een privérecord wordt verwijderd, wordt dit alles mee verwijderd, hoe het ook wordt verwijderd: één voor één of veel tegelijk, vanuit het dashboard, de API, Terraform of MCP, door de bewaartermijn voor opgeloste records of samen met het project. Runbookruns en correcties worden verwijderd met het incident of de waarschuwing waaraan ze gekoppeld zijn, privé of niet.

De opdrachten die een Runner voor een runbookrun of een correctie heeft uitgevoerd, met wat ze hebben afgedrukt, worden alleen gelezen door wie de run of de correctie mag lezen. Ze worden met de run verwijderd. De opdrachten van een verwijderde correctie blijven bewaard, als vastlegging van wat er op uw infrastructuur is uitgevoerd, en alleen Projecteigenaren en Projectbeheerders lezen ze. De opdrachten die OneUptime AI voor zijn eigen werk heeft uitgevoerd, volgen dat werk. Die van een chat, in AI vragen of in het AI-gesprek van een incident of waarschuwing, worden alleen gelezen door de persoon die de vraag stelde, niet door Projecteigenaren of Projectbeheerders, en door niemand meer zodra de chat is verwijderd. Die van een onderzoek worden gelezen door wie het onderzochte incident of de onderzochte waarschuwing mag lezen, en zodra dat record is verwijderd, alleen door Projecteigenaren en Projectbeheerders. Een API-sleutel leest de opdrachten van geen enkele chat.

Het werk van OneUptime AI in de code volgt ook een privé-incident of -waarschuwing. De Code-taken die zijn gestart vanuit het onderzoek ervan of vanuit een van de correcties ervan, de antwoorden daarop en de pull requests die ze hebben geopend, worden alleen gelezen door wie het record mag lezen, in de lijsten, filters, zoekopdrachten en tellingen van Code net als op de pagina van een taak zelf, en zodra het record is verwijderd, alleen door Projecteigenaren en Projectbeheerders. Een pull request openen vanuit een privérecord, met **Herstel-pull-request openen**, met **Pull request voor de code openen** onder een van de correcties ervan of voor een van de actiepunten van de postmortem ervan, vraagt wat het goedkeuren van de correcties ervan vraagt, via de teams die het bezitten, naast de personen die als eigenaar zijn genoemd. Iedereen anders wordt met de reden geweigerd, en op de pagina van het record zijn die knoppen vergrendeld en staat erbij waarom. Iedereen met toegang tot de repository leest de pull request, dus een pull request over een privérecord zegt wat de wijziging doet en niets over het record, niet de titel en niet de analyse van het onderzoek. Een Runner van vóór deze wijziging krijgt zo'n correctie niet, en de taak mislukt met het bericht de Runner bij te werken.

Ook het werk dat een privé-incident of -waarschuwing alleen bevat, volgt het record: een Code-taak die iemand vroeg met het record als context of waaraan een antwoord het toevoegde, de taak van een actiepunt uit een postmortem en een pull request die OneUptime AI opende vanuit het AI-gesprek van het record of vanuit AI vragen erover. Elk ervan wordt alleen gelezen door wie elk record mag lezen dat het bevat, en zodra een daarvan is verwijderd, alleen door Projecteigenaren en Projectbeheerders. Het verzoek voor een actiepunt van een privé-incident noemt het incident alleen bij zijn nummer en vraagt OneUptime AI het buiten de pull request te houden.

Wat OneUptime AI heeft bewaard, of waaraan een antwoord later een privérecord toevoegde, volgt het record zoals het nu is:

- De productiebeoordeling van een pull request toont, telt en noemt alleen de incidenten die u nu mag lezen. De punten van OneUptime AI over de andere worden weggelaten. De opmerking die al op de pull request staat, blijft zoals hij was.
- Een pull request die OneUptime AI vanuit een chat opent, bevat ook de incidenten en waarschuwingen die de chat een voor een opende, en die uit een lijst waarvan de pull request de titel citeert.
- De fix van een exception, de fix-pull request van een onderzoek, de prestatiefix van een trace, de pull request naar de code van een fix en de lopende fix van een AI-insight of van een functie in Profielen zeggen dat een taak verborgen is wanneer die een privé-incident of -waarschuwing bevat die u niet kunt openen. Ze tonen noch de voortgang noch de pull request ervan.

Een record dat een privérecord noemt zonder er deel van uit te maken, zoals een Data Security-probleem, een beveiligingszaak, een formulierinzending, een sessie-opname, of een openbare waarschuwing of een openbaar incident in een privé-episode, wordt gelezen zoals voorheen. Alleen wie het privérecord mag lezen, ziet daar de titel en de andere velden ervan: voor ieder ander vindt een filter erop het niet, en een lijst die het noemt, kan er niet op worden gesorteerd.

Workflows handelen niet op privérecords. De stappen van een workflow handelen als Projectbeheerder, maar krijgen nooit diens zicht op privé-incidenten, -waarschuwingen en -episodes geleend: ze vinden er geen, wijzigen er geen en voegen er niets aan toe, en een workflow start niet op zo'n record of op iets dat erbij hoort. Zie [Wat workflowstappen mogen](/docs/workflows/configuration#wat-workflowstappen-mogen).

### Regels die bij teams horen

Een bereikbaarheidsregel voor incidenten of waarschuwingen, een bereikbaarheidsregel voor episodes, een eigenaarsregel voor incidenten en een meldingsregel voor Slack of Microsoft Teams kunnen bij teams horen. Een regel die bij geen enkel team hoort, is van het project: iedereen wiens rechten het wijzigen van regels van die soort toestaan, wijzigt hem. Een regel die bij teams hoort, wordt alleen gewijzigd en verwijderd met de rechten van de teams waar hij bij hoort, en door de Projecteigenaren en Projectbeheerders. Iedereen die regels mag lezen, leest hem nog steeds en ziet bij welke teams hij hoort.

Kies de teams in het formulier van de regel, in **Verantwoordelijke teams** onder **Meer velden**. Daarvoor is het teamrecht van die soort regel nodig, zoals `CreateIncidentOnCallRuleOwningTeam`, dat Projecteigenaren en Projectbeheerders hebben. Teams aan een regel toevoegen of eruit verwijderen wijzigt de regel: zodra een regel bij teams hoort, wijzigen alleen die teams en Projecteigenaren en Projectbeheerders bij wie hij hoort. In een lijst met regels is een regel die alleen bij andere teams hoort voor u alleen-lezen: de acties om hem te bewerken en te verwijderen zijn vergrendeld en noemen de teams waar hij bij hoort.

Het recht van elk team reikt tot de regels die bij dat team horen. Iemand in twee teams, waarvan het ene bereikbaarheidsregels mag bewerken en het andere ze alleen mag lezen, bewerkt elke regel die bij geen enkel team hoort en de regels van het eerste team, en leest de regels die alleen bij het tweede team horen alleen. Een API-sleutel wijzigt een regel die bij teams hoort alleen met `ProjectOwner` of `ProjectAdmin`; een workflowstap handelt als Projectbeheerder. Via de API en Terraform zijn de verantwoordelijke teams van een regel eigen records, zoals `oneuptime_incident_on_call_rule_owning_team`.

## Recepten

**Een team dat alleen meekijkt.** Maak het team aan met **Kijker** onder **Toegang**. Voor alleen enkele gebieden kiest u **Machtigingen later kiezen** en voegt u de `*Viewer`-rollen per gebied toe die het moet zien.

**Piketengineers die hun eigen diensten beheren.** Geef het team `MonitorAdmin`, `IncidentMember` en `OnCallMember` met bereik **Eigen**, en voeg het team toe als eigenaar van de monitoren, het bereikbaarheidsbeleid en de roosters die het beheert. Wat de mensen ervan met deze machtigingen aanmaken, is al van hen.

**Externe partijen weg van productie.** Geef het team de rollen die het nodig heeft met bereik **Alle**, en voeg dan een **geblokkeerde machtiging** toe (onder **Meer instellingen** op de pagina Machtigingen van het team) voor de gevoelige vermogens, beperkt tot het label `Production`.

**Een CI-pipeline die alleen deployments meldt.** Maak een API-sleutel aan met **Machtigingen later kiezen**, en voeg dan op zijn pagina alleen de granulaire machtigingen toe die hij nodig heeft — geen rollen.

**Iemand die de facturatie niet mag wijzigen en geen facturen mag zien.** Geef hem `ProjectMember`, niet `ProjectAdmin`: een Projectbeheerder kan het abonnement, betaalmethoden en saldi niet wijzigen, maar leest en downloadt facturen wel. Wie de facturatiepagina's alleen mag lezen zonder iets te wijzigen, krijgt `BillingViewer`.

Als de toegang niet is wat u verwacht:

:::details Iemand kan iets niet zien of wijzigen wat hij zou moeten kunnen
Controleer of hij de uitnodiging heeft geaccepteerd: een openstaand teamlid heeft geen machtigingen. Open daarna elk van zijn teams: een blokkade zonder labels in welk team ook neemt het vermogen weg, en een bereik **Eigen** of met labels bereikt alleen eigen of gelabelde resources. Een vergrendelde knop noemt de machtiging die hij nodig heeft, of de blokkade die hem weigert. Bij een privé-incident, -waarschuwing of -episode tellen alleen de machtigingen van de teams die eigenaar ervan zijn en die van de personen die als eigenaar zijn genoemd: zie [Privé-incidenten, -waarschuwingen en -episodes](/docs/permissions/index#privé-incidenten-waarschuwingen-en-episodes).
:::

:::details Iemand mag meer dan u verwacht
Zijn toegang is de vereniging van alle teams waarin hij zit, dus zoek in elk team naar een toestemming, ook in **Admin** en **Owners**. Om een vermogen weg te nemen, wat zijn teams ook toestaan, voegt u in een van zijn teams een geblokkeerde machtiging toe.
:::

## Volgende stappen

:::cards
- [Machtigingsreferentie](/docs/permissions/reference): Elke rol en elke granulaire machtiging, gegenereerd uit de broncode van OneUptime.
- [SSO](/docs/identity/sso): Laat mensen aanmelden met uw identityprovider.
- [SCIM](/docs/identity/scim): Maak gebruikers en teamlidmaatschappen aan vanuit uw identityprovider.
- [API-referentie](/docs/api-reference/api-reference): Roep de API aan met een API-sleutel en zijn machtigingen.
:::
