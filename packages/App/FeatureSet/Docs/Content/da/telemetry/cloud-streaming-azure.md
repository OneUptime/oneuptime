# Stream Azure Monitor-metrikker og -logge

Et forbundet Azure-abonnement kan streame sine Azure Monitor-metrikker og ressourcelogge til OneUptime. Diagnosticeringsindstillinger sender dem til hændelseshubs i dit abonnement, og OneUptime læser hændelseshubbene hvert minut: de fleste nøglemetrikker ankommer få minutter efter, at Azure Monitor har dem, i stedet for ved forbindelsens næste læsning, og ressourcelogge ankommer som OneUptime-logge, hver arkiveret under den ressource, den handler om. Én kommando i Azure Cloud Shell sætter det op, og der er intet at køre.

:::cards
- [Sådan virker det](#sådan-virker-det): Diagnosticeringsindstillinger sender til en hændelseshub i hver region, og OneUptime læser dem.
- [Sæt streaming op](#sæt-streaming-op): Vælg, hvad der skal streames, slå læsning til, og kør én kommando.
- [Hvad der ankommer](#hvad-der-ankommer): Metrikker på de ressourcer, de måler, og logge på de ressourcer, de kommer fra.
- [Hvad kommandoen opretter](#hvad-kommandoen-opretter): Hver ressource og hver tilladelse, kommandoen opretter i dit abonnement.
- [Stop streaming](#stop-streaming): Stop læsningen, og slet derefter det, kommandoen oprettede.
:::

## Sådan virker det

```mermaid title="Fra Azure Monitor til OneUptime"
flowchart TB
    metrics["Platformmetrikker"] --> settings["Diagnosticerings-<br/>indstillinger"]
    logs["Ressourcelogge"] --> settings
    settings --> hubs["En hændelseshub<br/>i hver region"]
    ou["OneUptime"] -->|"læser hvert minut,<br/>Kafka på port 9093"| hubs
```

- **En hændelseshub i hver region.** En diagnosticeringsindstilling sender kun til en hændelseshub i sin ressources egen region, så kommandoen opretter et Event Hubs-navnerum i hver region, dine ressourcer ligger i, alle i én ressourcegruppe, og retter hver ressources diagnosticeringsindstilling mod hændelseshubben i dens region.
- **OneUptime læser dem.** Azure Monitor sender kun til en hændelseshub, en lagerkonto eller et Log Analytics-arbejdsområde, aldrig til en adresse hos dig: en hændelseshub, som OneUptime læser, er den vej, hvor du ikke skal køre noget. OneUptime logger ind som forbindelsens egen app, der må læse de hændelseshubs og intet andet.
- **Læsningerne overlader streamede metrikker til streamen.** Mens streamen leverer en ressourcetypes nøglemetrikker i en region, holder forbindelsens læsninger op med at skrive dem, den bærer, så intet datapunkt tælles to gange, og bliver ved med at skrive [dem, den ikke kan bære](#hvad-der-ankommer). Læsningerne bliver ved med at finde ressourcer, deres tilstand og deres ændringer, og tager metrikkerne tilbage efter 15 minutter uden en hændelse, eller mens en regions hændelser har ventet i dens hændelseshub i 15 minutter eller mere.
- **Hændelser venter, mens OneUptime ikke kan læse.** OneUptime husker, hvor langt det har læst hver partition, så det fortsætter, hvor det slap. De hændelseshubs, som kommandoen laver, gemmer deres hændelser i 24 timer. Forbindelsen siger, når den er bagud, og projektets ejere får en e-mail, før noget går tabt.
- **Hver region får sin tur.** OneUptime læser op til fire regioner ad gangen og læser videre uden at vente på næste minut, så længe der er mere. En hændelseshub giver omkring 2 MB i sekundet for hver gennemløbsenhed i sit navnerum, dobbelt så meget som den tager imod.

## Før du begynder

- **Et forbundet Azure-abonnement.** Forbind det først under **Cloud → Forbind**: se [Forbind en cloudkonto](/docs/telemetry/cloud-accounts).
- **En Projektejer, Projektadministrator eller Cloudadministrator.** Kun de kan slå læsning til og stoppe streaming.
- **Azure Cloud Shell**, logget ind som **Owner** af abonnementerne eller som **Contributor**, der også er **User Access Administrator**: kommandoen opretter en ressourcegruppe og en rolletildeling og ændrer diagnosticeringsindstillinger.
- **Til Microsoft Entra ID's logge, en Security Administrator** i lejeren, der også er **Owner** eller **Contributor** af den ressourcegruppe, kommandoen opretter: kun de må sende lejerens logge til en hændelseshub.
- **En vej ud til Azure, på en selvhostet OneUptime.** OneUptime læser hvert navnerum på `<namespace>.servicebus.windows.net` på port 9093, og navnerummene tager imod forbindelser fra internettet.

## Sæt streaming op

:::steps
### Åbn streamingdialogen

Gå til **Cloud → Forbind**, og vælg **Stream metrikker og logge** i Azure-abonnementets række.

### Vælg, hvad der skal streames

**Metrikker** streamer hver ressources nøglemetrikker, minut for minut, de metrikker, OneUptime viser og bedømmer hver ressource ud fra, undtagen [dem, en diagnosticeringsindstilling ikke kan sende](#hvad-der-ankommer), som forbindelsen bliver ved med at læse. **Metrikker og logge** tilføjer hver ressources egne logge, hver kategori, Azure fører for den, og **Protokoller** streamer kun ressourcelogge.

Under **Til Sikkerhedshændelser** får **Hvert abonnements aktivitetslog** kommandoen til at sende hvert abonnements ændringer, advarsler fra Defender for Cloud og afvisninger fra Azure Policy til den første regions hændelseshub, og **Microsoft Entra ID's login- og auditlogs** tilføjer en anden kommando til en Security Administrator i din lejer. [Sikkerhedshændelser](/docs/telemetry/security-events#find-sikkerhedshændelser-i-dine-logs) læser begge dele.

### Slå læsning til

Vælg **Slå læsning til**. OneUptime leder efter hændelseshubbene hvert minut og venter på dem, indtil kommandoen har oprettet dem.

### Kør kommandoen i Azure Cloud Shell

Kopiér kommandoen, kør den i Azure Cloud Shell, og vent, til den er færdig. Den fortæller hver region, den har oprettet en hændelseshub i, hvor mange ressourcer der sender til dem, og hvilke ressourcer den udelod, med Azures begrundelse.

### Kør Microsoft Entra ID's kommando, hvis du valgte den

Når den første kommando er færdig, kører en Security Administrator i lejeren den anden i Azure Cloud Shell. Den giver lejeren en diagnosticeringsindstilling, der sender Microsoft Entra ID's login-, audit- og risikologge til den første regions hændelseshub, og fortæller, hvad Azure bad om, når den afviser.

### Vent på de første hændelser

Dialogen spørger med få sekunders mellemrum, hvad der er ankommet. Azure begynder at sende få minutter efter, at kommandoen er færdig; dialogen fortæller så, hvad der kom hvorfra, og forbindelsens række siger **Streamer**.
:::

**Flere felter** rummer resten:

| Felt | Hvad det gør |
| --- | --- |
| **Abonnementer** | De abonnementer, der skal streames fra: til at begynde med dem, forbindelsen læser. Det første rummer hændelseshubbene, og OneUptime læser dem der. Højst 50 |
| **Sæt det op på en anden måde** | De navne, kommandoen bruger, så du kan sætte det op med Terraform eller portalen |

Når forbindelsen endnu ikke har læst noget abonnement, eller flere end 50, beder dialogen i stedet om **Abonnementer** før sine trin.

Når det første abonnement ikke er det, OneUptime læser hændelseshubbene i, siger dialogen det: vælg **Læs dem der**, før du kører kommandoen.

## Hvad der ankommer

| Hvad | Hvor det lander |
| --- | --- |
| Nøglemetrikker | På de cloudressourcer, de måler, i de samme serier, som forbindelsens læsninger skriver |
| Ressourcelogge | I logudforskeren, under forbindelsens telemetritjeneste, med abonnementet, regionen og kategorien som attributter |
| Logge for en ressource, OneUptime kender | Også på den ressource: dens side i Cloud får en fane **Protokoller** |

Streamen bærer de nøglemetrikker, forbindelsen læser minut for minut. Læsningerne bliver ved med at skrive resten efter deres tidsplan: en metrik, de læser med en grovere opløsning, fx et containerregistrys brugte lager, og hver nøglemetrik, en diagnosticeringsindstilling ikke kan sende, og som Azure Monitors liste over understøttede metrikker markerer som ikke eksporterbar i kolonnen DS Export:

{{AZURE_STREAM_KEPT_METRICS}}

Et Service Bus- eller Event Hubs-navnerum streamer ingen metrikker. Læsningerne læser dets nøglemetrikker for hver kø, hvert topic og hver hændelseshub, og navnerummets egne totaler lægger dem sammen, mens en diagnosticeringsindstilling kun sender navnerummets totaler, og slet ikke 4 af et Service Bus-navnerums 6 nøglemetrikker eller 2 af et Event Hubs-navnerums 4. Så læsningerne skriver dem alle, med eller uden stream, og ingen besked tælles to gange.

En Container Apps `Requests` bliver også hos læsningerne: de læser dem én gang pr. statuskodekategori, så dens 5xx-svar kan skelnes, mens en diagnosticeringsindstilling kun sender deres total.

En log arkiveres under sin ressource efter ressourcens ARM-id, der bæres som `cloud.resource_id`, og beholder sin kategori, handling, resultat og egenskaber som attributter, fx `azure.category`.

En post i aktivitetsloggen af kategorien `Administrative`, `Security` eller `Policy` og en login-, audit- eller risikopost fra Microsoft Entra ID ankommer hel, som sin logs brødtekst, også en, der handler om en ressourcegruppe, et abonnement eller lejeren frem for en ressource. Med [Find sikkerhedshændelser i dine logs](/docs/telemetry/security-events#find-sikkerhedshændelser-i-dine-logs) slået til læses hver som en sikkerhedshændelse, ligesom en fra en logpipeline, og gemmes én gang, uanset hvor mange veje den når OneUptime ad. Med **Hvert abonnements aktivitetslog** slået til giver kommandoen hvert abonnement en diagnosticeringsindstilling, der sender dets aktivitetslog til den første regions hændelseshub, og Microsoft Entra ID's kommando giver lejeren en.

En Key Vaults `AuditEvent`, en lagerkontos `StorageRead`, `StorageWrite` og `StorageDelete` og en Azure SQL-databases `SQLSecurityAuditEvents` ankommer også hele, hver arkiveret under sin ressource, og Sikkerhedshændelser læser dem, der betyder noget for sikkerheden: se [Azure-ressourcers egne auditlogs](/docs/telemetry/security-events#azure-ressourcers-egne-auditlogs). En Azure SQL-database sender kun sin audit, når dens auditering er slået til med Azure Monitor som destination.

Virtuelle maskiner, skaleringssæt, diske, netværksgrænseflader, virtuelle netværk, private slutpunkter, NAT-gateways, DNS-zoner og App Service-planer sender ingen egne ressourcelogge, så deres sider har ingen fane **Protokoller**. En container-apps logge er dens miljøs.

En lagerkontos logge er dens blob-, fil-, kø- og tabeltjenesters: kommandoen giver hver tjeneste sin egen diagnosticeringsindstilling, og deres logge arkiveres under kontoen, på dens fane **Protokoller**. De er hver anmodning, kontoen besvarer, så en travl konto sender mange.

## Hvad kommandoen opretter

Ressourcegruppen hedder `oneuptime-stream-` efterfulgt af de første 8 tegn i forbindelsens id. Den giver ikke OneUptime adgang til dine ressourcer: forbindelsens app må læse hændelseshubbene og intet mere.

| Ressource | Hvad den må |
| --- | --- |
| En ressourcegruppe, `oneuptime-stream-<suffix>`, i det første abonnement | Rummer hændelseshubbene, mærket med forbindelsens id som `oneuptime-connection` |
| Et Event Hubs-navnerum i hver region, `oneuptime-<suffix>-<region>`, på Standard-niveauet med 1 gennemløbsenhed | Tager imod det, diagnosticeringsindstillingerne i dets region sender |
| En hændelseshub i hvert, `oneuptime`, med 2 partitioner | Gemmer hændelserne i 24 timer, så OneUptime kan læse dem |
| Rollen **Azure Event Hubs Data Receiver** for forbindelsens app, kun på ressourcegruppen | Lader appen læse hændelseshubbene og intet andet |
| En diagnosticeringsindstilling på hver ressource, `OneUptime-<suffix>` | Sender ressourcens metrikker, logge eller begge dele til hændelseshubben i dens region |
| Med logge en diagnosticeringsindstilling på hver af en lagerkontos blob-, fil-, kø- og tabeltjenester, `OneUptime-<suffix>` | Sender tjenesternes logge til hændelseshubben i kontoens region |
| Med **Hvert abonnements aktivitetslog** en diagnosticeringsindstilling på hvert abonnement, `OneUptime-<suffix>` | Sender dets poster i kategorierne `Administrative`, `Security` og `Policy` til den første regions hændelseshub |
| Med Microsoft Entra ID's kommando lejerens diagnosticeringsindstilling, `OneUptime-<suffix>` | Sender lejerens login-, audit- og risikologge til den første regions hændelseshub |

En ressource i en global region, fx Front Door, sender til den første regions hændelseshub. En ressource, som Azure kun fører metrikker eller kun logge for, sættes op med det, den har, og en, der allerede har 5 diagnosticeringsindstillinger, det højeste Azure tillader, udelades. Azure fakturerer hvert navnerums gennemløbsenhed pr. time og de hændelser, diagnosticeringsindstillingerne sender.

## Stop streaming

:::steps
### Stop læsningen

Vælg **Stop streamingen** i abonnementets række under **Cloud → Forbind**. OneUptime holder straks op med at læse hændelseshubbene, og forbindelsen læser igen alle sine metrikker efter sin tidsplan. Det, der er læst, bliver.

### Slet det, kommandoen oprettede

Hændelseshubbene og diagnosticeringsindstillingerne bliver i Azure, og Azure fakturerer dem, indtil de slettes. Dialogen viser kommandoen: den sletter diagnosticeringsindstillingen på hver ressource, på lagerkontienes tjenester og på hvert abonnement og derefter ressourcegruppen, uanset hvilket abonnement der rummer den. Den sletter også Microsoft Entra ID's indstilling, når du må, og fortæller ellers, hvem der må.

```bash
oneuptime_stream_stop() {
  local SUB ID TYPE SERVICE N=0
  for SUB in '11111111-aaaa-4aaa-8aaa-111111111111' '22222222-bbbb-4bbb-8bbb-222222222222'; do
    while IFS=$'\t' read -r ID TYPE; do
      if [ -z "$ID" ]; then continue; fi
      az monitor diagnostic-settings delete --name OneUptime-6f1c3a2e --resource "$ID" --output none 2> /dev/null &
      N=$((N + 1))
      if [ $((N % 4)) -eq 0 ]; then wait; fi
      if [ "${TYPE,,}" = microsoft.storage/storageaccounts ]; then
        for SERVICE in blobServices fileServices queueServices tableServices; do
          az monitor diagnostic-settings delete --name OneUptime-6f1c3a2e --resource "$ID/$SERVICE/default" --output none 2> /dev/null &
          N=$((N + 1))
          if [ $((N % 4)) -eq 0 ]; then wait; fi
        done
      fi
    done < <(az resource list --subscription "$SUB" --query "[].[id, type]" --output tsv)
    az monitor diagnostic-settings subscription delete --subscription "$SUB" --name OneUptime-6f1c3a2e --yes --output none 2> /dev/null
  done
  wait
  if az rest --method get --url "/providers/microsoft.aadiam/diagnosticSettings/OneUptime-6f1c3a2e?api-version=2017-04-01" --output none 2> /dev/null; then
    az rest --method delete --url "/providers/microsoft.aadiam/diagnosticSettings/OneUptime-6f1c3a2e?api-version=2017-04-01" --output none 2> /dev/null && echo "Deleted Microsoft Entra ID's diagnostic setting OneUptime-6f1c3a2e." || echo "Microsoft Entra ID's diagnostic setting OneUptime-6f1c3a2e is left: a Security Administrator of the tenant deletes it, under Diagnostic settings in the Microsoft Entra admin center."
  fi
  for SUB in '11111111-aaaa-4aaa-8aaa-111111111111' '22222222-bbbb-4bbb-8bbb-222222222222'; do
    if [ "$(az group exists --subscription "$SUB" --name oneuptime-stream-6f1c3a2e 2> /dev/null)" = true ]; then
      az group delete --subscription "$SUB" --name oneuptime-stream-6f1c3a2e --yes --no-wait && echo "Deleting oneuptime-stream-6f1c3a2e in $SUB."
    fi
  done
}
oneuptime_stream_stop
```
:::

For at ændre, hvad der streames, skal du åbne **Stream metrikker og logge** igen, vælge, hvad der skal streames, og køre den nye kommando: den opdaterer det, den første kørsel oprettede, og opretter intet to gange.

## Sæt det op på en anden måde

Opret med Terraform eller portalen det, kommandoen opretter, med disse navne:

| Indstilling | Værdi |
| --- | --- |
| Ressourcegruppe | `oneuptime-stream-<suffix>`, i det abonnement, OneUptime læser hændelseshubbene i |
| Event Hubs-navnerum | `oneuptime-<suffix>-<region>`, ét i hver region med en ressource, der skal streames |
| Hændelseshub | `oneuptime`, i hvert navnerum, med en opbevaringstid på 24 timer eller mere: Azures egen standard er 1 time |
| Diagnosticeringsindstilling | `OneUptime-<suffix>` på hver ressource, til hændelseshubben i dens region, med navnerummets regel `RootManageSharedAccessKey` |
| Rolle | **Azure Event Hubs Data Receiver** for forbindelsens app, på ressourcegruppen |

Slå derefter læsning til, med det abonnement først under **Abonnementer**.

## Fejlfinding

:::details Dialogen bliver ved med at vente på de første hændelser
Tjek, at kommandoen er færdig, og at den har sagt, at en regions hændelseshub er klar: `az eventhubs namespace list --resource-group oneuptime-stream-6f1c3a2e` viser navnerummene. En diagnosticeringsindstilling sender kun det, Azure Monitor har, så en ressource, der intet laver, sender lidt. En ny rolle kan tage et par minutter om at træde i kraft: indtil da ser læsningerne ikke hændelserne.
:::

:::details Forbindelsen siger Stream fejler
Dialogen og rækkens værktøjstip siger hvorfor. Når appen ikke må læse hændelseshubbene, skal du køre kommandoen igen: den giver appen dens rolle igen. Når OneUptime ikke kunne nå dem, skal du tjekke, at navnerummene tager imod forbindelser fra internettet, og at en selvhostet OneUptime må nå port 9093.
:::

:::details Forbindelsen siger Stream er bagud eller Hændelser gik tabt
**Stream er bagud** betyder, at hændelser fra en region har ventet i dens hændelseshub i 10 minutter eller mere, og **Hændelser gik tabt**, at hændelseshubben slap nogle, før OneUptime læste dem. Rækkens værktøjstip nævner regionerne. Efter en tid, hvor det ikke kunne læse, indhenter OneUptime det selv. Når en region bliver ved med at være bagud, så stream færre logge, for eksempel en travl lagerkontos, eller giv dens navnerum en gennemløbsenhed mere, så den kan læses hurtigere. For at få mere tid kan du lade hændelseshubben gemme sine hændelser længere, op til 7 dage. En, som en ældre kommando har lavet, gemmer dem kun i en time.

```bash
az eventhubs eventhub update --resource-group oneuptime-stream-6f1c3a2e --namespace-name oneuptime-6f1c3a2e-eastus --name oneuptime --cleanup-policy Delete --retention-time 168
```
:::

:::details Kommandoen udelod ressourcer
Den viser dem, hver med Azures begrundelse. En ressource af en type uden diagnosticeringsindstillinger sender intet, og på en, der allerede har 5 diagnosticeringsindstillinger, skal en af dem slettes først. Kør derefter kommandoen igen.
:::

:::details Aktivitetsloggen eller Microsoft Entra ID's logge blev udeladt
Kommandoen fortæller, hvad Azure bad om. Et abonnements diagnosticeringsindstilling kræver `Microsoft.Insights/diagnosticSettings/write` på abonnementet, som dets Owner, Contributor og Monitoring Contributor har, og lejerens kræver en Security Administrator i lejeren. Begge kræver `Microsoft.EventHub/namespaces/authorizationRules/listKeys/action` på den ressourcegruppe, kommandoen opretter, som dens Owner og Contributor har. Kør derefter kommandoen igen.
:::

## Næste trin

:::cards
- [Forbind en cloudkonto](/docs/telemetry/cloud-accounts): Hvad en forbindelse læser, og hvor ofte.
- [Stream Google Cloud-logge](/docs/telemetry/cloud-streaming-google-cloud): Et Google Cloud-projekts logge, pushet via Pub/Sub.
- [Stream CloudWatch-metrikker og -logge](/docs/telemetry/cloud-streaming): En AWS-kontos, leveret af Amazon Data Firehose.
- [Protokoludforsker](/docs/telemetry/logs-explorer): Søg og filtrér i det, streamene har leveret.
:::
