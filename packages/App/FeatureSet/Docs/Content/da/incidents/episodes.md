# Episoder

En episode samler relaterede hændelser, eller relaterede advarsler, så dit team arbejder med dem som én: ét sted at se dem, én gruppe ejere, én status at kvittere for og løse. Grupperingsregler åbner episoder og føjer hændelser og advarsler til dem, efterhånden som de kommer (se [Grupperingsregler for hændelser](/docs/incidents/settings#grupperingsregler-for-hændelser)). Du kan også selv lægge hændelser i en episode, flere ad gangen: fra episoden eller fra hændelseslisterne.

Alt på denne side virker på samme måde for advarselsepisoder: læs "advarsel", hvor der står "hændelse". Hændelsesepisoder ligger under **Hændelser → Episoder**, advarselsepisoder under **Advarsler → Episoder**.

## Tilføj hændelser fra en episode

Åbn episoden, vælg **Medlemshændelser** i sidemenuen (`/dashboard/{projectId}/incidents/episodes/{episodeId}/incidents`), og klik på **Tilføj hændelser**. Dialogen viser de 50 nyeste hændelser, du kan se, og som endnu ikke er i episoden, hver med nummer, titel, status og alvorlighed. Søg efter titel eller nummer for at finde en ældre: `INC-42`, `42` og `#42` finder alle hændelse 42.

- Sæt flueben ved så mange, du har brug for, op til 100 ad gangen. Knappen tæller dem: **Tilføj 3 Hændelser**.
- En hændelse, der allerede er i en anden episode, siger det under sin titel med den episodes nummer. Tilføjer du den her, bliver den også dér: en hændelse kan være i mere end én episode. I et projekt, hvor en hændelse kun kan være i én episode, kan den ikke vælges: se [Én episode pr. hændelse](#én-episode-pr-hændelse).
- Kan nogle ikke tilføjes, forbliver dialogen åben og viser dem med årsagen; resten tilføjes.

## Tilføj hændelser fra hændelseslisterne

Vælg hændelser på listen **Hændelser**, eller på en hvilken som helst anden liste med hændelser, f.eks. en monitors, og åbn **Massehandlinger**:

| Handling | Hvad den gør |
| --- | --- |
| **Tilføj til eksisterende episode** | Vælg én episode. Igangværende episoder kommer først, de nyeste øverst, derefter dem, der er løst for nylig; søg efter titel eller nummer for at finde en anden. Før du tilføjer, siger dialogen, hvor mange af de valgte hændelser der allerede er i den episode, og som forbliver, som de er, og hvor mange der er i en anden episode, hvor de bliver. |
| **Tilføj til ny episode** | Opretter en episode med de valgte hændelser i. Den spørger kun om en titel og en alvorlighed, begge udfyldt ud fra den mest alvorlige valgte hændelse; titlen på en privat hændelse kopieres aldrig. Tilføj ejere, vagtpolitikker og noter på episodens egen side. |

Begge tager op til 100 valgte hændelser. Resultatet siger, hvor mange der blev tilføjet, hvor mange der allerede var i episoden, og hvilke der ikke blev tilføjet og hvorfor, med et link, der åbner episoden.

## Hvad tilføjelse gør

- **Én post i episodens feed** nævner hver tilføjet hændelse: de første 20 med nummer og titel, derefter hvor mange flere. Den sendes én gang til episodens Slack- eller Microsoft Teams-kanal, ikke én gang pr. hændelse, og for en episode, der oprettes med dem, følger den dér efter episodens oprettelsesbesked. En privat hændelse nævnes kun med sit nummer.
- **Hver hændelses eget feed** siger, hvilken episode den blev føjet til.
- **Episodens alvorlighed** hæves til den mest alvorlige hændelse, der føjes til en eksisterende episode, og sænkes aldrig. En ny episode starter med den alvorlighed, du vælger.
- **En løst episode forbliver løst.** At tilføje til den genåbner den ikke, og tilføjelse ændrer aldrig en hændelses status.
- **Episodens ejere får besked** om, at der er tilføjet hændelser, ligesom når én tilføjes alene. Når episoden oprettes med dem, dækker dens egen besked om oprettelsen dem.

## Tag en hændelse ud

Under **Medlemshændelser** tager **Fjern** på en række, eller på de valgte rækker fra **Massehandlinger**, hændelsen ud af denne episode alene. Selve hændelsen slettes ikke, og den bliver i alle andre episoder, den er i.

## Én episode pr. hændelse

En hændelse kan være i flere episoder på én gang. For at holde hver hændelse i højst én episode slår du **En hændelse kan kun være i én episode** til under **Hændelser → Indstillinger → Felter og arbejdsgang → Medlemskab af episoder**. For advarsler hedder kontakten **En advarsel kan kun være i én episode**, under **Advarsler → Indstillinger → Skabeloner og felter → Medlemskab af episoder**. Begge er slået fra, indtil du slår dem til, og kun Projektejere og Projektadministratorer kan ændre dem.

Mens den er slået til, bliver en hændelse, der er i en episode, ikke føjet til nogen anden:

- **Tilføj hændelser** viser kun de hændelser, der ikke er i nogen episode. En søgning finder også de andre, men en hændelse, der er i en anden episode, kan ikke afkrydses og siger det.
- **Tilføj til eksisterende episode** siger, hvor mange af de valgte hændelser der er i en anden episode, og tilføjer kun resten. Er de alle allerede i en episode, siger dialogen, at der ikke er noget at tilføje.
- **Tilføj til ny episode** udelader de valgte hændelser, der allerede er i en episode, og siger hvor mange. Gælder det dem alle, siger den, at der ikke er noget at tilføje.
- **Grupperingsregler** lader en hændelse, der allerede er i en episode, blive, hvor den er.
- **API'et, arbejdsgange og Terraform** følger samme regel: at tilføje en hændelse, der er i en anden episode, afvises med begrundelsen.

At slå den til tager ingen hændelse ud af en episode: en hændelse, der allerede er i flere, bliver i dem. For at flytte en hændelse tager du den ud med **Fjern** på siden **Medlemshændelser** i dens episode og føjer den derefter til den anden episode.

## Hvem kan tilføje

Tilføjelse kræver tilladelse til at føje hændelser til en episode, som rollerne Projektejer, Projektadministrator, Projektmedlem, Hændelsesadministrator og Hændelsesmedlem har, ligesom en brugerdefineret rolle med Create Incident Episode Member. Du kan kun tilføje hændelser, du kan se: en privat hændelse kan kun tilføjes af sine ejere og af Projektejere og Projektadministratorer. Tilføj til ny episode kræver også tilladelse til at oprette en episode. Når du ikke kan bruge en handling, er den låst, og dens værktøjstip nævner den tilladelse, der mangler.

## Med API'et

Føj flere hændelser til en episode i én anmodning:

```bash
curl -X POST 'https://oneuptime.com/api/incident-episode-member/add-incidents' \
  -H "ApiKey: $ONEUPTIME_API_KEY" \
  -H 'Content-Type: application/json' \
  -d '{
    "incidentEpisodeId": "<episode id>",
    "incidentIds": ["<incident id>", "<incident id>"]
  }'
```

Svaret nævner hver sendt hændelse præcis én gang: tilføjet, allerede i episoden eller ikke tilføjet og hvorfor. En anmodning med mere end 100 id'er afvises.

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

I et projekt, hvor en hændelse kun kan være i én episode, kommer en hændelse, der er i en anden episode, tilbage under `notAdded` med `Already in another episode. An incident can be in only one episode in this project.` som begrundelse.

For advarsler sender du `alertEpisodeId` og `alertIds` til `/api/alert-episode-member/add-alerts`. For at oprette en episode med hændelser i sender du deres id'er med den anmodning, der opretter episoden, `POST /api/incident-episode`, som `{ "data": { "title": "Checkout outage" }, "miscDataProps": { "incidentIdsToAdd": ["<incident id>"] } }`; for en advarselsepisode `POST /api/alert-episode` med `alertIdsToAdd`. Kan en af dem ikke tilføjes, oprettes der ingen episode.

## Hvem der leder en hændelsesepisode

En hændelsesepisodes **Oversigt** nævner dens **Hændelsesleder** i hovedet, den der har dit projekts primære rolle i episodens **Episoderoller**, ved siden af dens **Ejere**. Mens ingen har den rolle, og episoden er åben, åbner **Tildel** en liste over dit projekts personer lige under den. Mens episoden er åben, giver hændelseslederens navn rollen videre: Peg på det, og **Klik for at tildele på ny** vises under det. Klik så på det, eller tryk på Enter på det, og den, du vælger, overtager rollen i ét trin, på episoden og på alle hændelser i den. En hændelse, hvor en anden er hændelsesleder, beholder vedkommende. At give en rolle videre kræver tilladelse til at ændre episodens roller: rollerne **Projektejer**, **Projektadministrator**, **Projektmedlem**, **Hændelsesadministrator** og **Hændelsesmedlem** eller **Edit Incident Episode Role Member** i en brugerdefineret rolle, når deres tilladelse når denne episode. For alle andre, og på en løst episode, er navnet almindelig tekst. Advarselsepisoder har ingen roller.

## Skriv grundårsagen ned

En episodes side **Grundårsag** er stedet, hvor du skriver ned, hvorfor den skete, én gang for alle dens hændelser. Ved siden af grundårsagen viser den metrikkerne bag episoden: dem fra dens første hændelse, den tidligst erklærede, som telemetrikortet på episodens **Oversigt** viser dem, omkring det tidspunkt episoden startede og med episodens egne øjeblikke markeret. Vælg et andet interval, træk hen over en graf for at zoome ind, eller skift og tilføj metrikker lige der; sidens adresse husker, hvad du ændrede, så et link til den åbner de samme grafer. Når den hændelse ikke har gemt et øjebliksbillede af et metriktjek (en, der er erklæret i hånden på en metrikmonitor, for eksempel), viser siden den monitors metrikker, som monitoren læser dem nu, og siger det. En episode, hvis første hændelse ikke har metrikker bag sig, viser kun grundårsagen.
