# Episodes

Een episode bundelt samenhangende incidenten, of samenhangende waarschuwingen, zodat uw team ze als één geheel afhandelt: één plek om ze te zien, één groep eigenaren, één status om te bevestigen en op te lossen. Groeperingsregels openen episodes en voegen er incidenten en waarschuwingen aan toe zodra die binnenkomen (zie [Groeperingsregels voor incidenten](/docs/incidents/settings#groeperingsregels-voor-incidenten)). U kunt ook zelf incidenten aan een episode toevoegen, meerdere tegelijk: vanuit de episode of vanuit de incidentenlijsten.

Alles op deze pagina werkt op dezelfde manier voor waarschuwingsepisodes: lees "waarschuwing" waar "incident" staat. Incidentepisodes staan onder **Incidenten → Episoden**, waarschuwingsepisodes onder **Waarschuwingen → Episoden**.

## Incidenten toevoegen vanuit een episode

Open de episode, kies **Lidincidenten** in het zijmenu (`/dashboard/{projectId}/incidents/episodes/{episodeId}/incidents`) en klik op **Incidenten toevoegen**. Het venster toont de 50 nieuwste incidenten die u kunt zien en die nog niet in de episode zitten, elk met nummer, titel, status en ernst. Zoek op titel of nummer om een ouder incident te vinden: `INC-42`, `42` en `#42` vinden allemaal incident 42.

- Vink er zoveel aan als u nodig hebt, tot 100 tegelijk. De knop telt ze: **3 Incidenten toevoegen**.
- Een incident dat al in een andere episode zit, meldt dat onder zijn titel, met het nummer van die episode. Voegt u het hier toe, dan blijft het daar ook: een incident kan in meer dan één episode zitten. In een project waarin een incident maar in één episode kan zitten, kunt u het niet kiezen: zie [Eén episode per incident](#eén-episode-per-incident).
- Kunnen sommige niet worden toegevoegd, dan blijft het venster open en toont het ze met de reden; de rest wordt toegevoegd.

## Incidenten toevoegen vanuit de incidentenlijsten

Selecteer incidenten in de lijst **Incidenten**, of in een andere lijst met incidenten zoals die van een monitor, en open **Bulkacties**:

| Actie | Wat ze doet |
| --- | --- |
| **Aan bestaande episode toevoegen** | Kies één episode. Lopende episodes staan eerst, de nieuwste bovenaan, daarna de onlangs opgeloste; zoek op titel of nummer om een andere te vinden. Voordat u toevoegt, meldt het venster hoeveel van de geselecteerde incidenten al in die episode zitten, die blijven zoals ze zijn, en hoeveel in een andere episode zitten, waar ze blijven. |
| **Aan nieuwe episode toevoegen** | Maakt een episode aan met de geselecteerde incidenten erin. Er wordt alleen om een titel en een ernst gevraagd, beide ingevuld op basis van het ernstigste geselecteerde incident; de titel van een privé-incident wordt nooit overgenomen. Eigenaren, bereikbaarheidsbeleid en notities voegt u toe op de pagina van de episode. |

Beide nemen tot 100 geselecteerde incidenten. Het resultaat meldt hoeveel er zijn toegevoegd, hoeveel er al in de episode zaten en welke niet zijn toegevoegd en waarom, met een link die de episode opent.

## Wat toevoegen doet

- **Eén item in de feed van de episode** noemt elk toegevoegd incident: de eerste 20 met nummer en titel, daarna hoeveel er nog meer zijn. Het wordt één keer in het Slack- of Microsoft Teams-kanaal van de episode geplaatst, niet één keer per incident, en bij een episode die met de incidenten is aangemaakt, volgt het daar op het aanmaakbericht van de episode. Een privé-incident wordt alleen bij zijn nummer genoemd.
- **De eigen feed van elk incident** meldt aan welke episode het is toegevoegd.
- **De ernst van de episode** wordt verhoogd tot die van het ernstigste incident dat aan een bestaande episode wordt toegevoegd, en nooit verlaagd. Een nieuwe episode begint met de ernst die u kiest.
- **Een opgeloste episode blijft opgelost.** Toevoegen heropent haar niet, en toevoegen verandert nooit de status van een incident.
- **De eigenaren van de episode krijgen bericht** dat er incidenten zijn toegevoegd, net als wanneer er één los wordt toegevoegd. Wordt de episode met de incidenten aangemaakt, dan dekt haar eigen melding van het aanmaken ze.

## Een incident eruit halen

Onder **Lidincidenten** haalt **Verwijderen** op een rij, of op de geselecteerde rijen via **Bulkacties**, het incident alleen uit deze episode. Het incident zelf wordt niet verwijderd en blijft in elke andere episode waarin het zit.

## Eén episode per incident

Een incident kan tegelijk in meerdere episodes zitten. Om elk incident in hooguit één episode te houden, zet u **Een incident kan maar in één episode zitten** aan onder **Incidenten → Instellingen → Velden en workflow → Lidmaatschap van episodes**. Voor waarschuwingen heet de schakelaar **Een waarschuwing kan maar in één episode zitten**, onder **Waarschuwingen → Instellingen → Sjablonen en velden → Lidmaatschap van episodes**. Beide staan uit tot u ze aanzet, en alleen Projecteigenaren en Projectbeheerders kunnen ze wijzigen.

Zolang hij aanstaat, wordt een incident dat in een episode zit aan geen andere toegevoegd:

- **Incidenten toevoegen** toont alleen de incidenten die in geen enkele episode zitten. Zoeken vindt ook de andere, maar een incident dat in een andere episode zit, kunt u niet aanvinken, en het meldt dat.
- **Aan bestaande episode toevoegen** meldt hoeveel van de geselecteerde incidenten in een andere episode zitten, en voegt alleen de rest toe. Zitten ze allemaal al in een episode, dan meldt het dialoogvenster dat er niets toe te voegen is.
- **Aan nieuwe episode toevoegen** laat de geselecteerde incidenten weg die al in een episode zitten, en meldt hoeveel. Geldt dat voor allemaal, dan meldt het dat er niets toe te voegen is.
- **Groeperingsregels** laten een incident dat al in een episode zit, waar het is.
- **De API, workflows en Terraform** volgen dezelfde regel: een incident toevoegen dat in een andere episode zit, wordt geweigerd, met de reden.

Aanzetten haalt geen enkel incident uit een episode: een incident dat al in meerdere zit, blijft daarin. Om een incident te verplaatsen, haalt u het met **Verwijderen** weg op de pagina **Lidincidenten** van zijn episode en voegt u het daarna aan de andere episode toe.

## Wie mag toevoegen

Toevoegen vereist de machtiging om incidenten aan een episode toe te voegen. De rollen Projecteigenaar, Projectbeheerder, Projectlid, Incidentbeheerder en Incidentlid hebben die, net als een eigen rol met Create Incident Episode Member. U kunt alleen incidenten toevoegen die u kunt zien: een privé-incident kan alleen worden toegevoegd door zijn eigenaren en door de Projecteigenaren en Projectbeheerders. Aan nieuwe episode toevoegen vereist ook de machtiging om een episode aan te maken. Als u een actie niet kunt gebruiken, is ze vergrendeld en noemt haar tooltip de machtiging die ontbreekt.

## Met de API

Voeg meerdere incidenten in één verzoek aan een episode toe:

```bash
curl -X POST 'https://oneuptime.com/api/incident-episode-member/add-incidents' \
  -H "ApiKey: $ONEUPTIME_API_KEY" \
  -H 'Content-Type: application/json' \
  -d '{
    "incidentEpisodeId": "<episode id>",
    "incidentIds": ["<incident id>", "<incident id>"]
  }'
```

Het antwoord noemt elk verzonden incident precies één keer: toegevoegd, al in de episode, of niet toegevoegd en waarom. Een verzoek met meer dan 100 ID's wordt geweigerd.

```json
{
  "added": ["<incident id>"],
  "alreadyInEpisode": ["<incident id>"],
  "notAdded": [
    {
      "id": "<incident id>",
      "reason": "This incident does not exist in this project, or you do not have access to it."
    }
  ]
}
```

In een project waarin een incident maar in één episode kan zitten, komt een incident dat in een andere episode zit terug in `notAdded`, met `Already in another episode. An incident can be in only one episode in this project.` als reden.

Voor waarschuwingen stuurt u `alertEpisodeId` en `alertIds` naar `/api/alert-episode-member/add-alerts`. Om een episode met incidenten erin aan te maken, stuurt u hun ID's mee met het verzoek dat de episode aanmaakt, `POST /api/incident-episode`, als `{ "data": { "title": "Checkout outage" }, "miscDataProps": { "incidentIdsToAdd": ["<incident id>"] } }`; voor een waarschuwingsepisode `POST /api/alert-episode` met `alertIdsToAdd`. Als een ervan niet kan worden toegevoegd, wordt er geen episode aangemaakt.

## Wie een incidentepisode leidt

Het **Overzicht** van een incidentepisode noemt in de kop de **Incidentcommandant** ervan, wie de primaire rol van uw project heeft in de **Episoderollen** van de episode, naast de **Eigenaren** ervan. Zolang niemand die rol heeft en de episode open is, opent **Toewijzen** er direct onder een lijst van de mensen van uw project. Zolang de episode open is, draagt de naam van de commandant de rol over: wijs ernaar en eronder verschijnt **Klik om opnieuw toe te wijzen**, klik er dan op, of druk erop op Enter, en wie u kiest, neemt de rol in één stap over, op de episode en op elk incident erin. Een incident waarop iemand anders commandant is, houdt die persoon. Een rol overdragen vereist toestemming om de rollen van de episode te wijzigen: de rollen **Projecteigenaar**, **Projectbeheerder**, **Projectlid**, **Incidentbeheerder** en **Incidentlid**, of **Edit Incident Episode Role Member** in een aangepaste rol, wanneer hun toestemming deze episode bereikt. Voor ieder ander, en op een opgeloste episode, is de naam gewone tekst. Waarschuwingsepisodes hebben geen rollen.

## De hoofdoorzaak vastleggen

Op de pagina **Hoofdoorzaak** van een episode legt u vast waarom die gebeurde, één keer voor alle incidenten erin. Naast de hoofdoorzaak toont ze de metrieken achter de episode: die van het eerste incident, het vroegst gemelde, zoals de telemetriekaart van het **Overzicht** van de episode ze toont, rond het begin van de episode en met de eigen momenten van de episode gemarkeerd. Kies een ander bereik, sleep over een grafiek om in te zoomen, of wijzig en voeg metrieken daar meteen toe; het adres van de pagina onthoudt wat u wijzigde, zodat een link ernaar dezelfde grafieken opent. Heeft dat incident geen momentopname van een metriekcontrole bewaard (een incident dat met de hand op een metriekmonitor is gemeld, bijvoorbeeld), dan toont de pagina de metrieken van die monitor zoals de monitor ze nu leest, en zegt dat. Een episode waarvan het eerste incident geen metrieken achter zich heeft, toont alleen de hoofdoorzaak.
