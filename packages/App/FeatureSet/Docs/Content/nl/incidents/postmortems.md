# Postmortem-analyses

Een postmortem is het verslag na een incident: wat er gebeurde, waarom, wat het uw gebruikers kostte en wat er nu verandert. In OneUptime schrijft u het op het incident zelf. Uw team schrijft het samen: iedereen die het open heeft, ziet elke bewerking terwijl die wordt getypt, en kan opmerkingen bij de tekst plaatsen en de mensen vermelden die het nodig heeft. Het kan beginnen met uw eigen sjabloon of met een concept van OneUptime AI, en het kan op uw statuspagina worden gepubliceerd als de afsluitende update van het incident. Elk postmortem heeft ook een status, en **Incidenten → Postmortem-analyses** toont het postmortem van elk incident, zodat u ziet welke nog openstaan.

:::cards
- [Een postmortem schrijven](#een-postmortem-schrijven): Op de pagina Postmortem van het incident, samen en live.
- [Opmerkingen plaatsen en mensen vermelden](#opmerkingen-plaatsen-en-mensen-vermelden): De tekst bespreken en de mensen erbij halen die het nodig heeft.
- [Versiegeschiedenis](#versiegeschiedenis): Elke eerdere versie, om te vergelijken en te herstellen.
- [Beginnen met een sjabloon of een AI-concept](#beginnen-met-een-sjabloon-of-een-ai-concept): Uw eigen opzet, of een die OneUptime AI invult.
- [Het op uw statuspagina publiceren](#het-op-uw-statuspagina-publiceren): Het aan klanten tonen en abonnees één keer informeren.
- [Bijhouden hoe ver elk postmortem is](#bijhouden-hoe-ver-elk-postmortem-is): Niet gestart, Concept, Voltooid of een eigen status.
- [Alle postmortems zien](#alle-postmortems-zien): Filteren op eigenaar, ernst en status om de openstaande te vinden.
- [Actiepunten bijhouden](#actiepunten-bijhouden): Wat het team gaat doen, wie de eigenaar van elk punt is en wat het is geworden.
- [Postmortems van episodes](#postmortems-van-episodes): Eén verslag voor een groep incidenten.
:::

## Hoe een postmortem tot stand komt

Een postmortem heeft drie delen, allemaal op het incident: wat erin staat, dat uw team samen schrijft en dat OneUptime bewaart als de postmortem-notitie van het incident, in Markdown; de bijlagen, zoals schermafbeeldingen en rapporten; en of het op uw statuspagina staat. Ze staan op de pagina **Postmortem** van het incident, onder **Onderzoek** in het zijmenu. Wat erin staat, staat op de kaart **Postmortem**, met de opmerkingen en de eerdere versies; de bijlagen en de statuspagina staan op de kaart **Publicatie** eronder. Een postmortem heeft ook een status, die zegt hoe ver het is, en eigenaren: die van het incident.

```mermaid title="Van een opgelost incident naar een gepubliceerd postmortem"
flowchart TB
    R["Het incident is opgelost"] --> A["OneUptime AI stelt het op,<br/>als concepten aan staan"]
    R --> W["Of u begint zelf: leeg,<br/>sjabloon of AI"]
    A --> E["Uw team schrijft het<br/>samen"]
    W --> E
    E --> P{"Publiceren op<br/>de statuspagina?"}
    P -->|"Ja"| S["De statuspagina toont het"]
    S --> N["Abonnees horen<br/>het één keer"]
    P -->|"Nee"| K["Het blijft bij uw team"]
```

## Een postmortem schrijven

:::steps
### Het postmortem openen

Open het incident en klik in het zijmenu onder **Onderzoek** op **Postmortem**. De kaart **Postmortem** toont de **Status** en de **Eigenaren** van het postmortem, en daaronder de feiten waarop het gebaseerd is, gelezen uit het incident: de **Ernst**, wanneer het is **Gestart**, en de **Tijd tot bevestiging** en de **Tijd tot oplossing**. Zolang het incident nog open is, staat er ook bij hoe lang het tot nu toe heeft geduurd (**Duurde**). Is het opgelost, dan staat **Duurde** er alleen bij als het heropend en opnieuw opgelost is, want anders is de duur gelijk aan de tijd tot oplossing. **Eigenaren toevoegen**, naast de eigenaren, maakt een persoon of team uit uw project daar meteen eigenaar van het incident.

### Beginnen met schrijven

Klik in het postmortem, onder de feiten, en typ. Selecteer woorden om ze op te maken: een menu erboven, of eronder op een aanraakscherm, biedt **Vet**, **Cursief**, **Doorhalen**, **Code** en **Koppeling**. Koppen, lijsten, takenlijsten, tabellen en citaten zijn blokken. Typ `/` om een blok toe te voegen: **Incidenttijdlijn** voegt de statuswijzigingen en notities van het incident in als tabel, de oudste eerst, en **Postmortem-secties** de secties die een postmortem beantwoordt, van de samenvatting tot de geleerde lessen, elk met een regel die zegt wat erin hoort. Zolang het postmortem leeg is, biedt **Beginnen met**, eronder, hetzelfde aan, plus een sjabloon of een concept van OneUptime AI: zie [Beginnen met een sjabloon of een AI-concept](#beginnen-met-een-sjabloon-of-een-ai-concept).

Klik op een koppeling om die te volgen: een kaart eronder toont waar die heen gaat, en een klik op het adres opent die in een nieuw tabblad. Naast het adres verandert **Link bewerken** waar die heen gaat, en laat **Link verwijderen** de woorden als gewone tekst staan. Ctrl+klik (⌘+klik op een Mac) of een klik met de middelste muisknop opent een koppeling meteen, net als Alt+Enter (⌥↵ op een Mac) met de cursor in de koppeling. Wie het postmortem alleen kan lezen, opent een koppeling met een klik.

### Samen schrijven

Iedereen die het postmortem open heeft, kan er tegelijk aan schrijven: elke bewerking verschijnt bij de anderen terwijl die wordt getypt, met de cursor en de naam van wie schrijft. De kop van de kaart toont wie het verder nog open heeft, en of uw bewerkingen zijn bewaard: **Opslaan…**, daarna **Opgeslagen**.

### Afbeeldingen toevoegen

Plak een schermafbeelding waar die hoort, of sleep er afbeeldingen vanaf uw computer naartoe. U kunt ook `/` typen en **Afbeelding uploaden** kiezen. Een afbeelding mag tot 10 MB groot zijn. De anderen zien haar een paar seconden nadat ze is geüpload. Klik op een afbeelding om het formaat te wijzigen of haar weg te halen.

Iedereen die het postmortem kan lezen, ziet de afbeeldingen: uw team en, zodra het postmortem daar is gepubliceerd, de bezoekers van uw statuspagina.

### Bestanden bijvoegen

Rapporten, tijdlijnen en andere bestanden horen op de kaart **Publicatie**, onder het postmortem: klik op **Publicatie bewerken**, voeg ze toe onder **Postmortem-bijlagen** en klik op **Wijzigingen opslaan**.
:::

Er is geen knop om op te slaan: elke bewerking wordt bewaard terwijl die wordt getypt. De postmortem-notitie van het incident volgt drie seconden nadat het typen stopt, en zolang het typen doorgaat minstens elke 20 seconden, zodat de statuspagina, OneUptime AI en de API lezen wat uw team schreef. De eerste woorden zetten de status van het postmortem van **Niet gestart** op **Concept**: zie [Hoe een postmortem verschuift](#hoe-een-postmortem-verschuift).

Een bewerkingssessie eindigt zodra niemand het postmortem twee minuten lang heeft bewerkt. Een sessie die het heeft gewijzigd, wordt één keer vastgelegd in de feed van het incident, met het postmortem zoals het er dan uitziet, en gepost in het Slack- of Microsoft Teams-kanaal van het incident als het er een heeft. Ze wordt ook als versie bewaard: zie [Versiegeschiedenis](#versiegeschiedenis). Zolang het postmortem niet is gepubliceerd, hoort geen abonnee van de statuspagina ervan. The entry is one line with a link to the postmortem, rather than the postmortem itself.

Een postmortem schrijven vereist de rol Projecteigenaar, Projectbeheerder, Projectlid, Incidentbeheerder of Incidentlid, of een aangepaste rol met de machtiging Edit Incident. Wie het incident kan lezen, kan ook het postmortem lezen. Wie het niet kan schrijven, ziet **Alleen bekijken** in de kop van de kaart, en het postmortem zoals het geschreven is.

Om te schrijven zonder iets anders op het scherm, klikt u op **Volledig scherm**, de vierkante knop naast **⋯** in de kop van de kaart, of in het menu **⋯**. Het postmortem vult dan het venster, onder een balk die het incident noemt en in beeld houdt wie het verder nog open heeft, of uw bewerkingen zijn bewaard, de opmerkingen en het menu **⋯**. Op een breed scherm blijven de opmerkingen naast het postmortem en scrollen ze mee. Er wordt niets opnieuw geopend als u volledig scherm opent of sluit: de woorden die u las, blijven waar ze waren, en ook een opmerking die u aan het schrijven was. **Volledig scherm afsluiten**, of Esc, brengt het terug naar de pagina; een Esc die een menu, een dialoogvenster of de lijst `/` sluit, doet alleen dat. Iedereen die het postmortem kan lezen, kan het op volledig scherm lezen.

## Opmerkingen plaatsen en mensen vermelden

Bespreek het postmortem waar het geschreven wordt. **Opmerkingen**, naast het postmortem op een breed scherm en er anders onder, toont de open discussies: eerst die bij woorden van het postmortem, in de volgorde waarin die woorden staan, daarna die bij het hele postmortem. Het paneel is te zien zolang er discussies openstaan, en de knop met hun aantal in de kop van de kaart, **Opmerkingen tonen** of **Opmerkingen verbergen**, toont en verbergt het.

Naast een lang postmortem scrollen de opmerkingen mee terwijl u leest: de discussies over de tekst op het scherm komen in beeld, met een streep langs hun rand. Scrolt u door de opmerkingen of opent u een discussie, dan blijven ze staan tot u weer door het postmortem scrolt; een antwoord dat u aan het schrijven bent, blijft in beeld tot u het plaatst. **3 discussies hierboven** en **4 discussies hieronder**, boven en onder de lijst, tellen de open discussies die niet in beeld zijn, en met een klik gaat u ernaartoe.

- Om een opmerking bij enkele woorden te plaatsen, selecteert u ze en klikt u op **Opmerking** in het menu erboven. De woorden blijven gemarkeerd zolang de discussie open is: klik erop om de discussie te openen, of klik op de discussie om ze terug te vinden: ze komen in beeld en lichten even op.
- Om een opmerking bij het hele postmortem te plaatsen, klikt u op **Opmerking toevoegen aan postmortem**, de plusknop bovenaan het paneel **Opmerkingen**. Bij een postmortem dat nog geen opmerkingen heeft, opent **Opmerkingen tonen** het paneel **Opmerkingen** met het vak voor de eerste opmerking.
- Met **Antwoord** onder een discussie reageert u erop, en **Oplossen**, het vinkje bij haar eerste opmerking, sluit haar. **Opgeloste discussies tonen** geeft de gesloten discussies weer, elk met wie haar heeft opgelost, en **Heropenen**, waar **Oplossen** stond, opent er weer een.
- In het menu **⋯** van een opmerking kan de schrijver haar **Bewerken**, en kunnen de schrijver, een Projecteigenaar of een Projectbeheerder haar **Verwijderen**. Wie de opmerking verwijdert waarmee een discussie begint, verwijdert ook de antwoorden erop.

Om iemand te vermelden, typt u `@` en een deel van de naam, in het postmortem of in een opmerking, en kiest u de persoon uit de mensen van het project. Die krijgt per e-mail en push bericht, met de woorden rond de vermelding en een link naar het postmortem, tenzij die de instelling **Vermeld in een postmortem** wijzigt onder **Gebruikersinstellingen → Meldingsinstellingen**, op het tabblad **Incidenten**.

- Een opmerking informeert de mensen die ze vermeldt binnen een minuut, ieder van hen één keer, ook als ze later wordt bewerkt.
- Het postmortem informeert hen zodra de bewerkingssessie eindigt, dus een naam die wordt getypt en weer gewist, informeert niemand, en wie het al eerder vermeldde, krijgt niet opnieuw bericht. The message names the person who mentioned them, even when others edited the postmortem after them.
- Alleen leden van het project die het incident kunnen lezen, krijgen bericht, nooit de persoon die hen vermeldde.

Opmerkingen plaatsen vereist de rol Projecteigenaar, Projectbeheerder, Projectlid, Incidentbeheerder of Incidentlid, of een aangepaste rol met de bijbehorende machtiging voor postmortem-opmerkingen: Create Postmortem Comment om opmerkingen te plaatsen en te antwoorden, Edit Postmortem Comment om uw eigen opmerkingen te bewerken en discussies op te lossen of te heropenen, en Delete Postmortem Comment om uw eigen opmerkingen te verwijderen. Opmerkingen lezen vereist hetzelfde als het incident lezen. De opmerkingen van een privé-incident zijn, net als het incident zelf, alleen zichtbaar voor de gebruikers die eigenaar zijn, de leden van de teams die eigenaar zijn, Projectbeheerders en Projecteigenaren.

## Versiegeschiedenis

**Versiegeschiedenis**, in het menu **⋯** van de kaart **Postmortem**, toont de eerdere versies van het postmortem, de nieuwste eerst:

- één telkens wanneer een bewerkingssessie eindigt die het heeft gewijzigd, aangeduid met wanneer die eindigde en wie het als laatste bewerkte;
- één gemarkeerd als **Vóór de vervanging** telkens wanneer een sjabloon, een AI-concept of een herstel verving wat erin stond;
- de versies die uw team heeft opgeslagen. Om er een op te slaan, typt u een naam boven **Versie opslaan**, zoals **Naar de klant gestuurd**, en klikt u erop: de versie bewaart het postmortem zoals het er nu uitziet.

Klik op een versie om haar te lezen: **Wijzigingen sindsdien** toont de regels die sindsdien zijn toegevoegd en verwijderd, en **Zoals het was** toont de versie zoals ze was. **Deze versie herstellen** zet het postmortem terug zoals het toen was, voor iedereen die eraan schrijft. Wat er vlak daarvoor in stond, wordt eerst als versie bewaard, zodat ook een herstel ongedaan kan worden gemaakt.

Om het postmortem elders te gebruiken, opent u hetzelfde menu **⋯**: **Kopiëren als Markdown** kopieert het zoals het er nu uitziet, **Markdown downloaden** slaat het op als een bestand met de naam van het incident, zoals `incident-42-postmortem.md`, en **Afdrukken of opslaan als PDF** opent het afdrukvenster van uw browser, waar u het kunt afdrukken of als PDF kunt opslaan. Alleen het postmortem wordt afgedrukt: de naam van het incident en de feiten waarop het is gebaseerd, daarna wat het zegt, zonder de opmerkingen. De pagina afdrukken vanuit uw browser, met Ctrl+P (⌘P op een Mac), drukt hetzelfde af. Iedereen die het postmortem kan lezen, kan alle drie doen.

Een versie opslaan vereist de rol Projecteigenaar, Projectbeheerder, Projectlid, Incidentbeheerder of Incidentlid, of een aangepaste rol met de machtiging Create Postmortem Version, en een versie herstellen vereist ook dat u het postmortem kunt schrijven. Versies lezen vereist hetzelfde als het incident lezen. Een versie verandert nooit, en alleen Projecteigenaren en Projectbeheerders kunnen er een verwijderen, via de API.

## Beginnen met een sjabloon of een AI-concept

**Sjabloon toepassen** en **Generate with AI** vullen het postmortem voor u in. Ze staan in het menu **⋯** van de kaart **Postmortem**, en in **Beginnen met**, onder het postmortem, zolang het leeg is: **Sjabloon toepassen** zodra het project een postmortem-sjabloon heeft, en **Generate with AI** zolang AI voor het project aan staat. Een leeg postmortem krijgt het sjabloon of het concept meteen, voor iedereen die eraan schrijft: lees het en pas het aan zoals u uw eigen woorden zou aanpassen. Een geschreven postmortem vraagt het eerst, met **Postmortem vervangen?**: **Vervangen** vervangt wat erin staat voor iedereen die eraan schrijft, en bewaart wat erin stond in de versiegeschiedenis, gemarkeerd als **Vóór de vervanging**, zodat u het kunt herstellen. Zie [Versiegeschiedenis](#versiegeschiedenis).

### Een sjabloon toepassen

**Sjabloon toepassen** verschijnt zodra het project een postmortem-sjabloon heeft. Sjablonen maakt u onder **Incidenten → Instellingen → Sjablonen en notities → Postmortem-sjablonen**: zie [Postmortem-sjablonen](/docs/incidents/settings#postmortem-sjablonen). In OneUptime Cloud vereisen sjablonen het Growth-abonnement.

Klik op **Sjabloon toepassen**, kies er een onder **Selecteer sjabloon** in het dialoogvenster **Postmortemsjabloon toepassen** en klik op **Sjabloon toepassen**. Heeft het project maar één sjabloon, dan is dat al gekozen.

### Het met AI genereren

Klik op **Generate with AI**. Het dialoogvenster **Postmortem maken met AI** biedt een opzet aan onder **Selecteer sjabloon**: **Standard Postmortem**, **Detailed Technical Postmortem** of **Brief Postmortem**, daarna uw eigen postmortem-sjablonen. **Template Preview** toont de opzet, en u kunt die wijzigen voordat u genereert.

Klik onderaan het dialoogvenster op **Generate with AI**. OneUptime AI leest het incident (de beschrijving, de oorzaak en de oplossing, de statustijdlijn, de openbare en privénotities, de berichten in het Slack- of Microsoft Teams-kanaal, en wat er in [de gesprekken](/docs/workspace-connections/video-calls#transcripties-van-gesprekken) is gezegd) en schrijft het postmortem in uw opzet. Het komt erin op dezelfde manier als een sjabloon.

Genereren vereist dat AI voor het project is ingeschakeld, onder **Projectinstellingen → AI → AI-functies**, en een LLM-provider: zie [LLM-providers](/docs/ai/llm-provider). Het vereist ook de rol Projecteigenaar, Projectbeheerder, Projectlid, Incidentbeheerder of Incidentlid, of een aangepaste rol met de machtiging Edit Incident: wie het postmortem kan schrijven, kan het ook genereren.

### OneUptime AI het laten opstellen wanneer een incident is opgelost

Met **Een postmortem opstellen wanneer een incident is opgelost** aan stelt OneUptime AI het postmortem op telkens wanneer een incident wordt opgelost, slaat het op als notitie en post het in de feed van het incident zodat uw team het kan nakijken. De schakelaar staat onder **Incidenten → AI → Instellingen**, en staat aan voor nieuwe projecten.

- Het vervangt nooit een notitie die al is geschreven.
- Het schrijft nooit in een postmortem dat al is gepubliceerd, waar het concept ongecontroleerd op de statuspagina zou komen.
- Schrijft of publiceert uw team het postmortem terwijl het concept wordt opgesteld, dan blijft het postmortem zoals het is. Het concept wordt in de [versiegeschiedenis](#versiegeschiedenis) bewaard als **Draft by OneUptime AI**, om te lezen of te herstellen, en de feed van het incident vermeldt dat.
- Het vereist dat AI voor het project is ingeschakeld, en stopt voor die dag zodra het project zijn dagelijkse AI-limieten bereikt. Zie [Automatisch postmortem](/docs/ai/ai-sre#automatisch-postmortem).
- Is de transcriptie van het gesprek van het incident nog onderweg wanneer het incident wordt opgelost, dan wacht het tot OneUptime AI die heeft gelezen, zodat het concept meeneemt wat er in het gesprek is gezegd: tot zes uur terwijl de aanbieder de transcriptie maakt. Zie [Elk gesprek opnemen en transcriberen](/docs/workspace-connections/video-calls#elk-gesprek-opnemen-en-transcriberen).

#### Kiezen welke incidenten een concept krijgen, en met welk sjabloon

Zonder regel krijgt elk opgelost incident een concept, in de standaardopzet van OneUptime AI. **Postmortem-regels**, onder **Meer instellingen** op dezelfde pagina, veranderen dat:

- Een regel past bij **Alle incidenten**, of bij **Alleen incidenten die aan de voorwaarden voldoen** op monitoren, ernstniveaus, labels, monitorlabels, titel en beschrijving, zoals een AI-regel.
- Zijn **Sjablonen** zijn de postmortem-sjablonen die het concept mag volgen. Zonder sjabloon volgt het concept de standaardopzet; met één dat sjabloon; met meerdere het sjabloon dat volgens OneUptime AI het best bij het incident past. Het bericht van het concept in de feed noemt het sjabloon dat het volgde.
- Zijn **LLM-provider**, onder **Meer velden**, is de provider waarmee OneUptime AI het concept schrijft en het sjabloon ervan kiest. Is er geen gekozen, dan is het de standaardprovider van het project, anders de globale. Het bericht van het concept in de feed noemt de provider die een regel koos, of de provider die in plaats daarvan werd gebruikt, en waarom. Zie [Welke LLM-provider een regel gebruikt](/docs/ai/ai-sre#welke-llm-provider-een-regel-gebruikt).
- De eerste ingeschakelde regel die bij het incident past, beslist, vanaf de bovenkant van de lijst: sleep een regel om zijn plaats te veranderen. Een incident waar geen regel bij past, krijgt geen concept, en zolang de regels niet kunnen worden gelezen, krijgt geen enkel incident er een.
- **Een postmortem opstellen wanneer een incident is opgelost** blijft de enige schakelaar die concepten uitzet. Regels beslissen alleen over de concepten die OneUptime AI uit zichzelf opstelt: **Generate with AI** biedt elke opzet aan, wat de regels ook zeggen.
- Regels aanmaken, bewerken en herschikken vereist de rol Projecteigenaar of Projectbeheerder. In OneUptime Cloud vereisen sjablonen het Growth-abonnement: daaronder beslissen regels nog steeds welke incidenten een concept krijgen, en volgt elk concept de standaardopzet.

## Het op uw statuspagina publiceren

Een gepubliceerd postmortem is de afsluitende update van het incident voor uw klanten: de statuspagina toont de notitie, uitgelicht in de tijdlijn van het incident, met de bijlagen om te downloaden. Zolang het gepubliceerd is, komt wat uw team schrijft ook op de statuspagina, een paar seconden nadat het typen stopt.

:::steps
### Op Publicatie bewerken klikken

Klik op de kaart **Publicatie**, onder het postmortem, op **Publicatie bewerken**. Het dialoogvenster vraagt alles op één pagina: **Postmortem-bijlagen**, daarna **Publiceren op statuspagina**, dat uit staat, dus het postmortem blijft bij uw team.

### Publiceren op statuspagina aanzetten

Zet **Publiceren op statuspagina** aan. Er verschijnen nog twee velden: **Abonnees op de hoogte stellen**, dat aan staat, en **Postmortem gepubliceerd op**, dat op nu staat.

### Bepalen wie het hoort, en wanneer het verschijnt

Zet **Abonnees op de hoogte stellen** uit om te publiceren zonder abonnees te informeren. Wijzig **Postmortem gepubliceerd op** om een ander tijdstip naast het postmortem te tonen.

### Publiceren

Klik op **Wijzigingen opslaan**. De kaart toont nu **Postmortem zichtbaar op statuspagina?**, **Abonnees op de hoogte stellen**, **Meldingsstatus abonnee** en **Postmortem gepubliceerd op**.
:::

Wat bepaalt of klanten het zien, en of ze het horen:

- **Het incident moet op de statuspagina staan.** Een statuspagina toont een postmortem alleen bij een incident dat ze toont: **Zichtbaar op statuspagina** aan, en het incident niet privé.
- **De notitie moet iets zeggen.** Een postmortem dat met een lege notitie wordt gepubliceerd, wordt niet getoond, en niemand wordt geïnformeerd.
- **Abonnees worden één keer geïnformeerd**, de eerste keer dat de statuspagina het postmortem toont. Opnieuw opslaan, of bewerken terwijl het gepubliceerd is, werkt de pagina bij zonder iemand te informeren. Het eraf halen en opnieuw publiceren informeert hen opnieuw. Een postmortem dat wordt gepubliceerd terwijl het incident verborgen is, wordt verzonden zodra het incident zichtbaar wordt gemaakt.
- **Abonnees op de hoogte stellen wordt gelezen wanneer de melding uitgaat.** Het aanzetten nadat het postmortem is gepubliceerd, verzendt niets.

**Meldingsstatus abonnee** toont of de melding is verzonden, en biedt **Opnieuw proberen** als die mislukte. Zie [Het postmortem](/docs/status-pages/subscribers#de-postmortem) voor elk geval, en [Opnieuw proberen en opnieuw verzenden](/docs/status-pages/subscribers#opnieuw-proberen-en-opnieuw-verzenden).

**Postmortem gepubliceerd op** is ook het moment waarop het postmortem als gepubliceerd telt voor de meting **Tijd tot postmortem**: zie [Kant-en-klare metingen](/docs/incidents/settings#kant-en-klare-metingen).

## Bijhouden hoe ver elk postmortem is

Het postmortem van elk incident staat in een van de postmortem-statussen van het project, getoond onder **Status** bovenaan de kaart **Postmortem**. Een nieuw project heeft er vier. Een postmortem in **Niet gestart** of **Concept** staat nog open; een in **Voltooid** of **Niet nodig** niet:

| Status | Wat hij betekent | Staat nog open |
| --- | --- | --- |
| **Niet gestart** | Niemand heeft deze postmortem nog geschreven. | Ja |
| **Concept** | De postmortem wordt geschreven. | Ja |
| **Voltooid** | De postmortem is geschreven en klaar. | Nee |
| **Niet nodig** | Dit incident heeft geen postmortem nodig. | Nee |

### Hoe een postmortem verschuift

OneUptime verplaatst een postmortem op drie momenten uit zichzelf:

- Het postmortem van een nieuw incident begint in **Niet gestart**, of in **Concept** als het incident met een notitie wordt gemeld, of in **Voltooid** als die notitie meteen wordt gepubliceerd.
- De eerste notitie van een postmortem in **Niet gestart** verplaatst het naar **Concept**, of iemand haar nu schrijft, een sjabloon toepast of OneUptime AI haar opstelt.
- Publiceren op de statuspagina verplaatst het naar **Voltooid**, tenzij het al klaar is.

Het gaat nooit terug: de notitie leegmaken, of het postmortem van de statuspagina halen, laat de status waar hij is. Een status die iemand in dezelfde opslag kiest, geldt altijd.

### Zelf verplaatsen

Klik op de status, op de pagina **Postmortem** van het incident of in de rij in de lijst met postmortems, en kies er een onder **Postmortem verplaatsen naar**. Het postmortem wordt meteen verplaatst. Een postmortem verplaatsen vereist de rollen die er een schrijven, en iedereen die het incident kan lezen, ziet hoe ver het postmortem is.

### Eigen statussen maken

Heeft uw proces een eigen stap, zoals een beoordeling, voeg er dan een status voor toe. Open **Incidenten → Instellingen → Sjablonen en notities → Postmortem-statussen**, klik op **Postmortem-status aanmaken** en geef de status een naam, zoals **Ter beoordeling**, een kleur en een beschrijving. Een nieuwe status komt direct boven **Voltooid**; sleep een status om de plaats ervan te wijzigen. In OneUptime Cloud vraagt het toevoegen of wijzigen van een status het abonnement **Growth** of hoger.

Waar een status staat, bepaalt waarvoor hij telt, getoond onder **Telt als**: boven **Concept** telt hij als **Niet gestart**, vanaf **Concept** omlaag als **Bezig**, vanaf **Voltooid** omlaag als **Klaar**, en dan staat het niet meer open. **Ter beoordeling**, daartussen, staat nog open; **Niet nodig**, onder **Voltooid**, niet.

**Niet gestart**, **Concept** en **Voltooid** zijn ingebouwd, omdat OneUptime postmortems erin plaatst: u kunt ze een andere naam en kleur geven, maar niet verwijderen of archiveren, en ze houden hun volgorde. Archiveer een status die u niet meer gebruikt via het menu **⋯** van de rij: niemand kan er nog een postmortem naartoe verplaatsen, de postmortems erin blijven tot iemand ze verplaatst, en de lijst filtert er nog steeds op. **Gearchiveerde postmortem-statussen**, ingeklapt onder de tabel, toont ze, met **Uit het archief halen** om er een terug te halen. Statussen maken, bewerken en verwijderen vereist de rol Projecteigenaar, Projectbeheerder of Incidentbeheerder, of een aangepaste rol met de bijbehorende machtiging voor postmortem-statussen.

## Alle postmortems zien

**Incidenten → Postmortem-analyses** toont het postmortem van elk incident in het project, het nieuwste eerst, met de kolommen **Incident**, **Titel**, **Postmortem-status**, **Ernst**, **Eigenaren** en **Verklaard**. **Bekijken** op een rij opent de pagina **Postmortem** van het incident.

Boven de lijst telt een tegel per status de postmortems erin. Klik op een tegel om alleen die te tonen, en klik er nog eens op om ze weer allemaal te tonen.

Filter de lijst met de chips erboven: **Eigenaar**, een persoon of een team; **Ernst**; **Postmortem-status**; **Status incident**; **Labels**; en **Getroffen resources**. Om te zien welke postmortems een team nog schuldig is voor uw ernstigste incidenten, kiest u het team onder **Eigenaar**, de ernst onder **Ernst**, en **Niet gestart** en **Concept** onder **Postmortem-status**. De filters staan in het adres van de pagina, dus u kunt de lijst als bladwijzer opslaan of delen.

Om er veel tegelijk te wijzigen, selecteert u ze en opent u **Bulkacties**: **Postmortem-status wijzigen** verplaatst ze allemaal naar één status, zoals **Niet nodig** voor incidenten die er geen nodig hebben, en **Eigenaar toevoegen** en **Eigenaar verwijderen** wijzigen wie de eigenaar is.

## Actiepunten bijhouden

De actiepunten van een postmortem zijn wat uw team gaat doen zodat het incident niet opnieuw gebeurt. Elk actiepunt wordt op het incident vastgelegd, met een eigenaar, een prioriteit, een vervaldatum en een status, zodat geen ervan een regel in de notitie blijft die niemand opvolgt. De kaart **Actiepunten** staat onder de kaart **Postmortem** op de pagina **Postmortem** van het incident.

- Om een actiepunt toe te voegen, typt u het in de regel onder de lijst en klikt u op **Actiepunt toevoegen**.
- Om een actiepunt een eigenaar te geven, kiest u **Aan mij toewijzen** of **Aan iemand anders toewijzen** in het menu **⋯** ervan.
- Om een actiepunt een vervaldatum te geven, kiest u **Actiepunt bewerken** in het menu **⋯** ervan en stelt u de **Vervaldatum** in. Een open actiepunt waarvan de vervaldatum is verstreken, meldt in rood dat het te laat is.
- Om aan te geven welke het belangrijkst zijn, stelt u in hetzelfde dialoogvenster de **Prioriteit** in: **Hoog**, **Gemiddeld** of **Laag**. Dit is optioneel.
- Om aan te geven waar het werk wordt bijgehouden, zoals in een ticket in Jira of ServiceNow, zet u het adres ervan in **Koppeling**, in hetzelfde dialoogvenster. Het actiepunt toont het dan als een link, die in een nieuw tabblad opent. [Een workflow kan dit invullen](#jira-of-servicenow-gelijk-houden).
- Om een actiepunt te sluiten, vinkt u het aan zodra het klaar is. **Markeren als ‘Wordt niet gedaan’** in het menu **⋯** ervan sluit het wanneer het team besluit het niet te doen, en **Heropenen** opent het weer. Elk actiepunt vermeldt wie het sloot en wanneer.

De kaart toont hoeveel er klaar zijn, zonder de actiepunten die als **Wordt niet gedaan** zijn gemarkeerd. Het toevoegen, sluiten en overdragen van een actiepunt wordt vastgelegd in de feed van het incident.

### De actiepunten uit uw notitie bijhouden

Het concept van OneUptime AI en elk postmortem-sjabloon eindigen met een sectie met actiepunten: een checklist, of een tabel met de kolommen `Owner`, `Priority` en `Due Date`. Heeft de notitie zo'n sectie, dan noemt de kaart de punten die het incident nog niet bijhoudt, met een knop om ze allemaal bij te houden. Elk punt wordt een actiepunt:

- een aangevinkt vakje wordt een actiepunt dat klaar is;
- een vervaldatum die de notitie als datum schrijft, zoals 2026-11-20, wordt de vervaldatum, in uw tijdzone;
- een prioriteit `High`, `Medium` of `Low` wordt de prioriteit ervan, en de eerste link erin wordt de koppeling ervan;
- een punt met de titel van een actiepunt dat al wordt bijgehouden, wordt overgeslagen, zodat opnieuw bijhouden niets toevoegt.

De kop van de sectie kan `Action Items`, `Follow-ups`, `Next Steps` of `How We Prevent It` zijn, of dezelfde woorden in een andere taal van het dashboard.

### Een actiepunt omzetten in een pull request, een test of een monitor

Elk open actiepunt kan via het menu **⋯** ervan worden wat het vraagt:

| Actie | Wat er gebeurt |
| --- | --- |
| **Pull request openen met AI** | OneUptime AI brengt de wijziging aan in een repository die u kiest en opent een pull request ter beoordeling. Het incident en het postmortem ervan gaan mee met het verzoek. |
| **Test schrijven met AI** | OneUptime AI schrijft een test die het incident had ontdekt, in het eigen testframework van de repository, en opent daarmee een pull request. |
| **Monitor maken** | **Monitor maken** opent met de naam van het actiepunt. Zodra de monitor is aangemaakt, verwijst het actiepunt ernaar en is het klaar. |

Het actiepunt toont daarna wat het is geworden: de fase van de taak, zoals **Taak bezig** of **Pull request staat open**, met een link naar de taak in [Code](/docs/ai/ai-agent), en de pull request; of de monitor. Wordt de pull request gemerged, dan is het actiepunt vanzelf klaar, en de feed van het incident meldt dat.

De twee AI-acties vereisen dat AI voor het project is ingeschakeld, en een repository waarin OneUptime AI kan werken. Is er geen verbonden, dan biedt het menu in plaats daarvan **Een repository verbinden** aan. Een verzoek vereist hetzelfde als een verzoek in Code, plus de machtiging om het actiepunt te bewerken.

Bij een privé-incident worden de taak en de pull request ervan alleen gelezen door wie het incident mag lezen. Het verzoek noemt het incident alleen bij zijn nummer en vraagt OneUptime AI het buiten de pull request te houden, die iedereen met toegang tot de repository leest.

### Alle actiepunten zien

**Incidenten → Actiepunten** toont de actiepunten van alle postmortems in het hele project, met de eerstvolgende vervaldatum bovenaan, elk met het incident, de eigenaar, de prioriteit, de vervaldatum, de status en de koppeling. Klik op de kolom **Prioriteit** om de belangrijkste bovenaan te zetten. Filter de lijst op **Status**, **Eigenaar**, **Prioriteit** en **Vervaldatum**, en **Bekijken** op een rij opent de pagina **Postmortem** van het incident.

Actiepunten lezen vereist hetzelfde als het incident lezen. Ze toevoegen, wijzigen en verwijderen vereist de rol Projecteigenaar, Projectbeheerder, Projectlid, Incidentbeheerder of Incidentlid, of een aangepaste rol met de bijbehorende machtiging voor postmortem-actiepunten. De actiepunten van een privé-incident zijn, net als het incident zelf, alleen zichtbaar voor de gebruikers die eigenaar zijn, de leden van de teams die eigenaar zijn, Projectbeheerders en Projecteigenaren.

### Jira of ServiceNow gelijk houden

Houdt uw team het werk in een andere tool bij, dan opent een [workflow](/docs/workflows/index) daar een ticket voor elk actiepunt en zet het adres van het ticket in de **Koppeling** ervan. OneUptime heeft zelf geen synchronisatie: er gaat niets naar buiten, tenzij een workflow die u inschakelt het verstuurt.

Begin voor Jira met twee sjablonen, onder **Jira** in het dialoogvenster **Een workflow maken**:

- **Create a Jira issue when a postmortem action item is added** opent een issue voor elk nieuw actiepunt.
- **Close the postmortem action item when its Jira issue is done** sluit het actiepunt in OneUptime wanneer het werk in Jira klaar is.

[Sjablonen voor actiepunten](/docs/integrations/jira#sjablonen-voor-actiepunten) zegt wat elk ervan nodig heeft.

Voor ServiceNow, of een andere tool met een API, bouwt u de workflow uit drie blokken:

1. De trigger **Bij aanmaken: Postmortem-actiepunt**. Klik onder **Velden om door te geven** op **Veld toevoegen** en kies wat het ticket nodig heeft, zoals **Beschrijving** en **Prioriteit**.
2. Een **API-aanroep POST (JSON)**-blok dat het ticket aanmaakt, zoals [ServiceNow](/docs/integrations/servicenow#het-record-aanmaken) voor een incident laat zien. Stel de **Identifier** ervan in op `create-ticket`.
3. Een **Postmortem-actiepunt bijwerken (één record)**-blok dat het adres van het ticket terugschrijft. Stel de **Query** ervan in op `{"_id": "{{local.components.incident-postmortem-action-item-on-create-1.returnValues.model._id}}"}`, en de **Gegevens (JSON-object)** op:

   ```json
   {
     "link": "https://your-instance.service-now.com/incident.do?sys_id={{local.components.create-ticket.returnValues.response-body.result.sys_id}}"
   }
   ```

Om het actiepunt vanuit de andere tool te sluiten, laat u die een tweede workflow met een **Webhook**-trigger aanroepen, die het actiepunt vindt aan de hand van zijn `link`, zoals het tweede Jira-sjabloon doet.

Voor de actiepunten van een privé-incident start geen workflow, dus ze blijven in OneUptime.

## Postmortems van episodes

Een incidentepisode heeft ook een pagina **Postmortem**, onder **Onderzoek**: één verslag voor elk incident in de episode. Klik op **Postmortem bewerken** om het te schrijven, en op **Wijzigingen opslaan** om het op te slaan: het postmortem van een episode wordt in een dialoogvenster geschreven, niet samen, en heeft geen opmerkingen of versiegeschiedenis. **Sjabloon toepassen** en **Generate with AI**, op de kaart ervan, openen dat dialoogvenster met het postmortem ingevuld, om te lezen en aan te passen voordat u het opslaat, en de AI leest de episode en de incidenten die erin zitten.

Het postmortem van een episode is alleen de notitie: het heeft geen bijlagen, en geen statuspagina toont het. OneUptime AI stelt er geen uit zichzelf op wanneer een episode wordt opgelost. Genereren vereist de rol Projecteigenaar, Projectbeheerder, Projectlid, Incidentbeheerder of Incidentlid, of een aangepaste rol met de machtiging Edit Incident Episode. Het heeft ook geen status, en de lijst met postmortems laat het weg.

Waarschuwingen en onderhoudsgebeurtenissen hebben geen postmortem.

## Via de API

Een postmortem is een set velden van het incident, gelezen en geschreven via `/api/incident` zoals de rest van het incident:

| Veld | Wat het is |
| --- | --- |
| `postmortemNote` | Wat er in het postmortem staat, in Markdown, zoals uw team het het laatst heeft geschreven. |
| `showPostmortemOnStatusPage` | Of het postmortem op uw statuspagina's is gepubliceerd. Begint op `false`. |
| `notifySubscribersOnPostmortemPublished` | Of abonnees worden geïnformeerd wanneer het wordt gepubliceerd. Begint op `true`. |
| `postmortemPostedAt` | Het tijdstip dat de statuspagina ernaast toont. |
| `postmortemStatusId` | De status van het postmortem: een van de statussen van het project, onder `/api/incident-postmortem-status`. |

Een `postmortemNote` die via de API wordt geschreven, wordt samengevoegd met het postmortem dat uw team aan het schrijven is: elke open editor toont haar meteen, en bewerkingen die nog niet in de notitie staan, blijven bewaard. De feed van het incident legt haar meteen vast.

`showPostmortemOnStatusPage` als `true` schrijven over een geschreven `postmortemNote` publiceert het postmortem, zoals **Publicatie bewerken** doet. Dat verplaatst het postmortem ook naar **Voltooid**, tenzij dezelfde schrijfactie `postmortemStatusId` instelt.

De opmerkingen van een postmortem zijn eigen records, onder `/api/incident-postmortem-comment`: elk met zijn `incidentId`, zijn `note`, de `threadId` van de opmerking waarop het antwoordt, de `quotedText` waarbij het is geplaatst, de `mentionedUserIds` die het informeert en, bij de opmerking waarmee een discussie begint, `isResolved`. De versies staan onder `/api/incident-postmortem-version`: elk met `incidentId`, `markdown`, `name` en `kind` (`Saved`, `EditingSession` of `BeforeReplace`). Een versie die u aanmaakt, bewaart het postmortem zoals het er op dat moment uitziet, welke `markdown` u ook stuurt.

De actiepunten van een postmortem zijn eigen records, onder `/api/incident-postmortem-action-item`: elk met `incidentId`, `title`, `description`, `ownerUserId`, `priority` (`High`, `Medium` of `Low`), `dueDate`, `link` (een `http`- of `https`-adres) en `status` (`Open`, `Done` of `WontDo`). Workflows kunnen starten wanneer er een wordt aangemaakt, gewijzigd of verwijderd. Een workflow kan deze velden ook zelf instellen.

## Problemen oplossen

:::details Het postmortem meldt Offline of Niet opgeslagen
**Offline** betekent dat de pagina de verbinding met OneUptime kwijt is. Schrijf gewoon verder: uw bewerkingen blijven op de pagina en worden verzonden zodra de verbinding terug is, en dan staat er weer **Opgeslagen**. **Niet opgeslagen** betekent dat OneUptime uw laatste bewerkingen niet heeft bewaard: u kunt het postmortem niet meer wijzigen, of het is te groot om te bewaren, en de tooltip zegt welke van de twee. Kopieer wat u schreef met **Kopiëren als Markdown** voordat u de pagina verlaat. Een postmortem dat te groot is om te bewaren, wordt weer opgeslagen zodra u er een deel van verwijdert.
:::

:::details Sjabloon toepassen staat niet op de kaart
Het project heeft nog geen postmortem-sjabloon, of uw rol kan ze niet lezen. Maak er een onder **Incidenten → Instellingen → Sjablonen en notities → Postmortem-sjablonen**. In OneUptime Cloud vereisen sjablonen het Growth-abonnement.
:::

:::details Generate with AI meldt dat AI uit staat, of dat u de machtiging mist
Zet AI aan onder **Projectinstellingen → AI → AI-functies**. Genereren vereist de rol Projecteigenaar, Projectbeheerder, Projectlid, Incidentbeheerder of Incidentlid, of een aangepaste rol met de machtiging Edit Incident.
:::

:::details Het postmortem staat niet op de statuspagina
Controleer drie dingen: **Publiceren op statuspagina** staat aan, de notitie is niet leeg, en het incident wordt op de statuspagina getoond (**Zichtbaar op statuspagina** aan, en niet privé).
:::

:::details Abonnees zijn niet over het postmortem geïnformeerd
**Abonnees op de hoogte stellen** stond uit bij het publiceren, of het incident is verborgen: dan wordt het verzonden zodra het incident zichtbaar wordt gemaakt. **Meldingsstatus abonnee** op de kaart vertelt welke het was.
:::

:::details Er verscheen geen AI-concept toen het incident werd opgelost
Het incident had al een notitie, het postmortem was al gepubliceerd, er paste geen postmortem-regel bij, of **Een postmortem opstellen wanneer een incident is opgelost** staat uit. AI moet voor het project zijn ingeschakeld, en het project mag zijn dagelijkse AI-limieten niet hebben bereikt. Is de transcriptie van het gesprek van het incident onderweg, dan komt het concept zodra OneUptime AI die heeft gelezen.
:::

:::details De status van een postmortem verschoof niet toen de notitie werd geschreven
Alleen een postmortem in **Niet gestart**, of in een eigen status boven **Concept**, verschuift uit zichzelf, bij de eerste notitie. Een postmortem dat al bezig of klaar is, blijft waar het is, net als een status die iemand in dezelfde opslag koos. Verplaats het zelf via de status: zie [Zelf verplaatsen](#zelf-verplaatsen).
:::

## Volgende stappen

:::cards
- [Incidenten – Overzicht](/docs/incidents/index): De andere pagina's van het incident, van melden tot oplossen.
- [Incidentinstellingen en automatisering](/docs/incidents/settings): Postmortem-sjablonen en de meting van de tijd tot postmortem.
- [Abonnees en aankondigingen](/docs/status-pages/subscribers): Alles wat een statuspagina haar abonnees vertelt.
- [AI SRE](/docs/ai/ai-sre): Wat OneUptime AI uit zichzelf doet na een incident.
:::
