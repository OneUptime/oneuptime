# Onderhoudsregels en instellingen

De configuratie van onderhoud staat in **Gepland onderhoud**, niet in de **Projectinstellingen**: de regels die op elke nieuwe gebeurtenis werken, en de instellingen die elke gebeurtenis in het project vormgeven. Deze pagina is de naslag voor elk ervan, en voor wie ze mag wijzigen.

:::cards
- [De regels die een nieuwe gebeurtenis doorloopt](#de-regels-die-een-nieuwe-gebeurtenis-doorloopt): Op volgorde, en wat elke regel doet.
- [Herinneringsregels](#herinneringsregels): Eigenaren herinneren tot een gebeurtenis voltooid is.
- [Instellingen](#instellingen): Notitiesjablonen, aangepaste velden, metingen en nummering.
- [Wie ze mag wijzigen](#wie-ze-mag-wijzigen): De onderhoudsrollen, en de abonnementen.
:::

## Waar de onderhoudsinstellingen staan

Open **Gepland onderhoud** via het menu **Producten** in de bovenste balk. De secties **Regels** en **Instellingen** van het zijmenu zijn eerst ingeklapt, dus klap ze eerst uit. Elke pagina hier geldt voor het hele project, op een adres dat begint met `/dashboard/{projectId}/scheduled-maintenance-events/settings/`.

| Regelpagina        | Wat ze doet                                                         |
| ------------------ | ------------------------------------------------------------------- |
| **Eigenaarsregels** | Voegt eigenaren toe aan passende gebeurtenissen.                   |
| **Runbook-regels** | Start runbooks voor passende gebeurtenissen.                        |
| **Labelregels**    | Voegt labels toe aan passende gebeurtenissen.                       |
| **Herinneringsregels** | Herinnert eigenaren met een interval tot een gebeurtenis voltooid is. |
| **Auditlogboeken** | Toont wie een van deze regels heeft gemaakt, gewijzigd of verwijderd, en wanneer. |

De sectie **Instellingen** bevat **Onderhoudsstatus**, behandeld in [Onderhoudsstatussen](/docs/scheduled-maintenance/states), **Onderhoudssjablonen**, behandeld in [Sjablonen en terugkerende gebeurtenissen](/docs/scheduled-maintenance/templates), en daarna **Notitie-sjablonen**, **Goedkeuring van openbare notities**, **Aangepaste velden**, **Metingen**, **Agenda-instellingen** en **Nummering**. **Agenda-instellingen** wordt behandeld in [Onderhoudsagenda](/docs/scheduled-maintenance/calendar#externe-agendas), de rest hieronder.

De sectie **Werkruimte** bevat de Slack- en Microsoft Teams-regels die gebeurtenissen in kanalen plaatsen: elke gebeurtenis zodra die is aangemaakt, daarna de statuswijzigingen, notities, toegevoegde en verwijderde eigenaren en herinneringen ervan, zoals elke regel kiest in zijn stap **Updates**. Zie [Slack](/docs/workspace-connections/slack#meldingsregels) en [Microsoft Teams](/docs/workspace-connections/microsoft-teams#meldingsregels).

## De regels die een nieuwe gebeurtenis doorloopt

```mermaid title="De regels die een nieuwe gebeurtenis doorloopt, op volgorde"
flowchart TB
    created["Een nieuwe gebeurtenis"] --> owners["Eigenaarsregels<br/>voegen eigenaren toe"]
    owners --> labels["Labelregels<br/>voegen labels toe"]
    labels --> runbooks["Runbook-regels<br/>starten runbooks"]
    runbooks --> reminders["Herinneringsregels<br/>plannen herinneringen"]
```

De regels verschillen in hoe ze meerdere treffers afhandelen:

- **Eigenaarsregels**, **Labelregels** en **Runbook-regels** werken allemaal wanneer ze passen. Eigenaren en labels die meerdere regels toevoegen, worden één keer toegevoegd.
- **Herinneringsregels** worden van boven naar beneden in hun lijst gecontroleerd, en de eerste die past wint. Sleep een regel om zijn plaats te wijzigen; een nieuwe regel komt onderaan.

Een nieuwe regel begint ingeschakeld; zet **Ingeschakeld** uit in het bewerkformulier om haar te pauzeren, en de lijst toont voor elke regel een groen **Ingeschakeld** of een grijs **Uitgeschakeld**. Eigenaars-, label- en runbook-regels werken op gebeurtenissen die worden gemaakt nadat je ze opslaat. Om een eigenaars- of labelregel toe te passen op gebeurtenissen die je al hebt, gebruik je **Nu uitvoeren**: zie [Regels uitvoeren op bestaande resources](/docs/configuration/run-rules-now).

## Eigenaars- en labelregels

**Eigenaarsregels** voegen eigenaar-gebruikers en -teams toe aan nieuwe gebeurtenissen die passen, en **Labelregels** voegen labels toe. Er een maken kost twee stappen: **Overeenkomst**, de voorwaarden, en daarna **Eigenaren** of **Labels**, wat de regel toevoegt.

In de stap **Overeenkomst** begint **Geldt voor** bij **Alle onderhoudsgebeurtenissen**: de regel werkt op elke nieuwe gebeurtenis. Om haar in te perken, kies je **Alleen onderhoudsgebeurtenissen die aan de voorwaarden voldoen**, vul je de voorwaarde in die opent en klik je op **Voorwaarde toevoegen** voor elke volgende. Met twee of meer voorwaarden kies je **Voldoet aan alle**, waarbij elke voorwaarde moet gelden, of **Voldoet aan één**, waarbij één genoeg is.

| Voorwaarde                                                      | Vergelijkt met                                                             |
| --------------------------------------------------------------- | -------------------------------------------------------------------------- |
| **Monitoren**, **Gebeurtenislabels**, **Monitorlabels**         | **Heeft een van**, **Heeft alle** of **Heeft geen van** de monitoren of labels die je kiest. |
| **Gebeurtenistitel**, **Gebeurtenisbeschrijving**, **Monitornaam**, **Monitorbeschrijving** | **Bevat**, **Bevat niet**, **Is gelijk aan**, **Is niet gelijk aan**, **Begint met**, **Eindigt met**, zonder op hoofdletters te letten, of **Komt overeen met patroon** en **Komt niet overeen met patroon**, voor een reguliere expressie of een `*`-jokerteken. |

- **Een regel kan overnemen.** Ingeklapt onder **Eigenaren overnemen** of **Labels overnemen** geven zes schakelaars de eigenaren of labels door van de monitoren, hosts, Kubernetes-clusters, Docker-hosts, Podman-hosts en services van de gebeurtenis.
- **Een nieuwe regel moet iets toevoegen**: kies minstens één eigenaar of label, of zet een schakelaar aan.
- **Eigenaren op de hoogte stellen**, onder **Meer velden** van een eigenaarsregel, bepaalt of de toegevoegde personen bericht krijgen.

[Label- en eigenaarsregels](/docs/configuration/label-and-owner-rules) behandelt het formulier stap voor stap, voor elk soort resource.

## Runbook-regels

**Runbook-regels** starten een runbook wanneer een nieuwe gebeurtenis past, zoals een checklist vóór elke database-upgrade. Ze passen op dezelfde dingen als eigenaars- en labelregels; gebeurtenissen hebben geen ernstniveau, dus runbook-regels voor onderhoud bieden er geen aan. De uitvoering wordt aan de gebeurtenis gekoppeld, op haar pagina **Runbooks**. Zie [Runbook-regels](/docs/runbooks/rules).

## Herinneringsregels

**Gepland onderhoud → Regels → Herinneringsregels** herinnert de eigenaren van een gebeurtenis tot het werk is goedgekeurd. Elke gebeurtenis krijgt de eerste regel die bij haar past, van boven naar beneden in de lijst.

:::steps
### Kiezen voor welke gebeurtenissen

Klik op **Scheduled Maintenance Reminder Rule aanmaken**. Laat onder **Overeenkomst** de keuze **Alle onderhoudsgebeurtenissen** staan om aan elke gebeurtenis te herinneren, of kies **Alleen onderhoudsgebeurtenissen die aan de voorwaarden voldoen** en dan de **Labels** waarvoor ze geldt.

### Het interval instellen

Stel onder **Herinneringen** het **Herinneringsinterval (minuten)** in, hoe vaak de eigenaren worden herinnerd, en kies onder **Eigenaren herinneren** wanneer. De **Naam** volgt beide, zoals 'Elke 30 minuten herinneren terwijl het bezig is', totdat je zelf een naam typt, en een **Beschrijving** wacht onder **Meer velden**. Maak daarna de regel aan.
:::

| Antwoord | Wanneer de eigenaren worden herinnerd |
| --- | --- |
| **Terwijl het bezig is** | Vanaf het begin van de gebeurtenis tot het einde ervan. Een nieuwe regel begint met dit antwoord. |
| **Voordat het begint** | Vanaf het moment dat de gebeurtenis gepland is tot het begin ervan. |
| **Voordat het begint en terwijl het bezig is** | Vanaf het moment dat de gebeurtenis gepland is tot het einde ervan. |

De API en Terraform weigeren een regel die zou wachten tot de gebeurtenis begint en zou stoppen zodra die begint: die zou nooit een herinnering sturen. Een oudere regel die zo is opgeslagen, staat in de lijst met **Herinnert nooit**, en het formulier vraagt je te kiezen wanneer er herinnerd wordt.

Eigenaren krijgen elke herinnering als **Onderhoudsherinnering**, die voor elk nieuw lid per e-mail aanstaat. Een herinneringsregel opslaan, wijzigen of verwijderen koppelt elke gebeurtenis die nog niet voltooid is opnieuw aan een regel. Wijzig je alleen de naam of beschrijving, dan blijven de volgende herinneringen zoals ze zijn. Om de herinneringen voor één gebeurtenis te stoppen, zet je **Herinneringen sturen** uit op haar pagina **Instellingen**; dat slaat op zodra je omschakelt.

Deze herinneringen zijn voor je team. De herinneringen die de abonnees van je statuspagina's krijgen voordat een gebeurtenis begint, stel je in op de gebeurtenis zelf, onder **Herinneringen vóór de gebeurtenis**. Een herinnering die niet kan uitgaan wanneer ze aan de beurt is, wordt elke minuut opnieuw geprobeerd tot de gebeurtenis begint of de volgende herinnering aan de beurt is, en niemand krijgt ze twee keer. De feed van de gebeurtenis zegt wanneer er een is opgegeven.

## Instellingen

### Notitiesjablonen

**Gepland onderhoud → Instellingen → Notitie-sjablonen** bevat kant-en-klare tekst voor onderhoudsupdates. De kaart **Openbare of privé-notitiesjablonen voor onderhoudsgebeurtenissen** toont ze; **Notitiesjabloon voor gepland onderhoud aanmaken** vraagt om een **Sjabloonnaam**, een **Sjabloonbeschrijving** en de **Notitie**. Een sjabloon wordt aangeboden wanneer iemand een openbare of privénotitie bij een gebeurtenis schrijft en wanneer iemand haar status wijzigt, en de tekst kan vóór het plaatsen worden bewerkt. Anders dan notitiesjablonen voor incidenten vullen notitiesjablonen voor onderhoud geen variabelen in.

### Goedkeuring van openbare notities

**Gepland onderhoud → Instellingen → Goedkeuring van openbare notities** laat de openbare notities van onderhoudsgebeurtenissen goedkeuren voordat ze worden gepubliceerd. De pagina werkt zoals die van de incidenten, met een eigen schakelaar en eigen stappen: zet **Goedkeuring vereisen voordat openbare notities worden gepubliceerd** aan en kies onder **Wie keurt goed** wie goedkeurt. Zo kunnen onderhoudsnotities goedkeuring nodig hebben terwijl incidentnotities dat niet hebben, of door andere mensen worden goedgekeurd. Alleen **Projecteigenaar** en **Projectbeheerder** kunnen haar wijzigen. Zie [Goedkeuring van openbare notities](/docs/incidents/settings#goedkeuring-van-openbare-notities) voor de stappen, en [Goedkeuring van openbare notities](/docs/incidents/notes-owners-and-feed#goedkeuring-van-openbare-notities) voor wat een notitie doet terwijl ze wacht.

### Aangepaste velden

**Gepland onderhoud → Instellingen → Aangepaste velden** voegt eigen velden toe aan elke gebeurtenis, zoals een wijzigingsticket of een klantniveau. Vul ze in op de pagina **Aangepaste velden** van een gebeurtenis, of via de API als `customFields`. Een veld kan zijn waarde kopiëren uit een aangepast veld van een monitor in plaats van getypt te worden: zie [Velden gekopieerd van een monitor](/docs/incidents/settings#velden-die-uit-een-monitor-worden-gekopieerd), wat voor gebeurtenissen net zo werkt.

### Metingen

**Gepland onderhoud → Instellingen → Metingen** meet hoe lang dingen duren bij elke gebeurtenis. Kies **Vertraagde start**, van de geplande start tot de echte start, **Uitloop**, van het geplande einde tot het echte einde, of **Duur van het onderhoud**, van de start tot het einde; of twee eigen momenten met **Iets anders**. Elke meting wordt getoond op de pagina van de gebeurtenis en in een grafiek gezet als `oneuptime.scheduled-maintenance.measurement.<key>`. Zie [Metingen](/docs/incidents/settings#metingen), wat voor gebeurtenissen net zo werkt.

### Nummering

**Gepland onderhoud → Instellingen → Nummering** bepaalt de tekst vóór de nummers van gebeurtenissen: `SM-` in een nieuw project, of `#` zonder voorvoegsel. **Bijwerken** vraagt om het **Nummerprefix van gepland onderhoud** en toont het nummer als voorbeeld terwijl je typt. Alleen gebeurtenissen die daarna worden gemaakt, krijgen het nieuwe voorvoegsel; bestaande houden hun nummers. De regels voor een voorvoegsel staan in [Nummervoorvoegsels](/docs/incidents/settings#nummervoorvoegsels).

De kaart **Volgend nummer** eronder stelt het nummer in dat de volgende gebeurtenis krijgt, om de nummers van een andere tool voort te zetten: **Bijwerken** opent **Volgend nummer van gepland onderhoud**, dat hoger moet zijn dan het hoogste tot nu toe. Zie [Volgende nummers](/docs/incidents/settings#volgende-nummers).

> [!NOTE]
> In OneUptime Cloud vragen aangepaste velden het abonnement **Growth** of hoger, net als het toevoegen en wijzigen van onderhoudsstatussen en sjablonen.

## Workflows

Elk onderhoudsmodel heeft workflowtriggers en -acties, naar het model genoemd: **Bij aanmaken: Onderhoudsgebeurtenis**, **Bij bijwerken: Onderhoudsgebeurtenis**, **Bij aanmaken of bijwerken: Onderhoudsgebeurtenis** en **Bij verwijderen: Onderhoudsgebeurtenis**, hetzelfde voor **Scheduled Maintenance State Timeline** en de andere, en acties zoals **Onderhoudsgebeurtenis aanmaken (één record)** en **Onderhoudsgebeurtenis bijwerken (één record)**. Definities van aangepaste velden en meetwaarden zijn de uitzonderingen: ze hebben geen workflowstappen. Zie [Workflows – Overzicht](/docs/workflows/index).

## Wie ze mag wijzigen

| Rol                               | Wat ze mag                                                                                           |
| --------------------------------- | ---------------------------------------------------------------------------------------------------- |
| **Onderhoudskijker**  | Leest gebeurtenissen en wijzigt niets.                                                               |
| **Onderhoudslid**  | Maakt, wijzigt en verwijdert gebeurtenissen met hun notities, statustijdlijnen en eigenaren, en beide soorten sjablonen. |
| **Onderhoudsbeheerder**   | Alles wat een lid doet, en maakt, wijzigt en verwijdert daarnaast onderhoudsstatussen.               |

Regels, aangepaste velden en metingen vragen **Projecteigenaar** of **Projectbeheerder**, of een aangepaste rol met de eigen machtiging van die pagina, zoals **Create Scheduled Maintenance Owner Rule**. Runbook-regels accepteren ook **Runbookbeheerder**. **Projectlid** werkt met gebeurtenissen en sjablonen, net als **Onderhoudslid**. Zie [Gebruikers, teams en machtigingen](/docs/permissions/index).

## Probleemoplossing

:::details Een eigenaarsregel heeft niemand aan een nieuwe gebeurtenis toegevoegd
Open de regel en controleer haar voorwaarden: met **Voldoet aan alle** moet elke voorwaarde kloppen. Tekst wordt vergeleken zoals hij geschreven is, op hoofdletters na, dus **Bevat** `db upgrade` past niet op 'DB-Upgrade'; kies **Komt overeen met patroon** en schrijf `db.upgrade`. Een regel werkt bovendien alleen op gebeurtenissen die na het opslaan worden gemaakt: gebruik **Nu uitvoeren** voor de gebeurtenissen die je al hebt.
:::

:::details Eigenaren kregen geen herinnering
Controleer of een herinneringsregel past op de labels van de gebeurtenis, of **Herinneringen sturen** bij de gebeurtenis aanstaat en of **Onderhoudsherinnering** aanstaat in de meldingsinstellingen van de eigenaren. Een regel met **Terwijl het bezig is** stuurt niets voordat de gebeurtenis begint.
:::

## Volgende stappen

:::cards
- [Onderhoudsstatussen](/docs/scheduled-maintenance/states): De pagina Onderhoudsstatus, en wat elke status doet.
- [Sjablonen en terugkerende gebeurtenissen](/docs/scheduled-maintenance/templates): De pagina Onderhoudssjablonen, in detail.
- [Label- en eigenaarsregels](/docs/configuration/label-and-owner-rules): Het regelformulier, stap voor stap.
- [Meldingsinstellingen](/docs/notifications/notification-settings): Hoe elke eigenaar kiest wat hem bereikt.
:::
