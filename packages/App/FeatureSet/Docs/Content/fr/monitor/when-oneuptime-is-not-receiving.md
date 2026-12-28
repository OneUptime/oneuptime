# Quand OneUptime ne reçoit pas de données

Pendant que OneUptime redémarre, est mis à niveau ou résorbe un retard, rien de ce qu'envoient vos agents, collecteurs, sondes et émetteurs de heartbeat ne peut atteindre vos moniteurs. OneUptime enregistre quand cela se produit et ne retient jamais ce temps contre un serveur, un hôte ou toute autre ressource : ce temps n'a pas été surveillé, ce n'est donc pas une indisponibilité.

## Fonctionnement

Chaque processus OneUptime qui reçoit des données enregistre toutes les 30 secondes qu'il reçoit, tant qu'il peut joindre les bases de données où il conserve les données. OneUptime laisse de côté trois sortes de temps :

- Pas de réception : aucun processus n'a rien enregistré depuis plus de 90 secondes. OneUptime était arrêté, en cours de redémarrage ou de mise à niveau, ou ne pouvait pas joindre l'une de ses bases de données.
- Reconnexion : les 2 premières minutes après que OneUptime reçoit de nouveau, pendant que les agents se reconnectent et envoient ce qu'ils ont gardé.
- Rattrapage : tant que la file des données en attente de traitement a plus d'une minute de retard, le temps écoulé depuis les plus anciennes données qui y attendent encore. Pour les moniteurs qui lisent la télémétrie, les données en attente d'enregistrement comptent de la même façon, quel que soit le serveur où elles attendent.

```mermaid title="Le temps que OneUptime laisse de côté"
flowchart TB
    receiving["Réception"] -->|"aucun enregistrement pendant 90 secondes"| down["Pas de réception"]
    down -->|"un processus enregistre de nouveau"| grace["Reconnexion pendant 2 minutes"]
    grace --> again["Réception"]
```

Certains mettent plus de temps que ces 2 minutes à se manifester de nouveau. OneUptime les attend donc avant de les considérer comme silencieux :

- Un agent d'infrastructure d'une version antérieure à 18.8.0 peut faire une pause de 5 minutes avant de réessayer. Son serveur est déclaré hors ligne au plus tôt 6 minutes après que OneUptime reçoit de nouveau. Il en va de même pour une sonde d'une telle version démarrée pendant l'interruption.
- Une tâche cron, ou tout ce qui envoie selon un calendrier, n'envoie rien deux fois. Ce qu'elle a envoyé pendant l'interruption est perdu, et l'envoi suivant arrive à son heure. Les moniteurs de requêtes entrantes et d'e-mails entrants l'attendent encore aussi longtemps que rien n'était arrivé au retour de OneUptime, mais pas plus que les minutes de leurs critères, et une heure au maximum.

Ce qui était déjà silencieux depuis trop longtemps avant l'interruption n'est pas attendu.

Un redémarrage de moins de 90 secondes n'est pas une interruption : les collecteurs renvoient ce qu'ils n'ont pas pu livrer.

## Ce qui change pendant ce temps

| Où | Ce que fait OneUptime |
| --- | --- |
| Moniteurs de serveur / VM | Le filtre **En ligne** ne compte que les minutes pendant lesquelles OneUptime recevait : par défaut, un serveur est hors ligne après 3 minutes de silence que OneUptime aurait pu entendre. |
| Moniteurs de requêtes entrantes et d'e-mails entrants | **Reçu dans le délai (minutes)** et **Non reçu dans le délai (minutes)** ne comptent que les minutes pendant lesquelles OneUptime recevait. Quand un tel critère est rempli, sa raison indique combien de ces minutes ont été laissées de côté. |
| Moniteurs d'hôte, Kubernetes, Docker, de métriques, de journaux, de traces et les autres moniteurs qui lisent la télémétrie | Une vérification dont la fenêtre contient du temps sans réception attend que ce temps ait quitté la fenêtre, et jamais plus de 15 minutes après sa fin. D'ici là, rien ne change : aucun changement de statut, et aucun incident ni alerte n'est ouvert ou résolu. Tant que OneUptime a du retard, une vérification lit jusqu'aux plus anciennes données encore en attente plutôt que jusqu'à maintenant. |
| Filtres avec **Évaluer ce critère sur une période donnée** | Quand les résultats des vérifications précédentes attendent depuis plus d'une minute d'être enregistrés, un tel filtre n'est pas évalué : il n'ouvre et ne résout rien. Les filtres sur la dernière vérification sont évalués comme toujours. |
| Hôtes, clusters et le reste de l'inventaire | Une ressource ne passe à **Déconnecté** qu'une fois son seuil de silence, 15 minutes pour la plupart, écoulé pendant que OneUptime recevait. |
| Sondes et agents IA | Passent à **Déconnecté** après 3 minutes de silence pendant que OneUptime recevait. |
| Graphiques de **Disponibilité** des hôtes, des hôtes Docker et Podman et des clusters Kubernetes | Ce temps est ombré comme **Non surveillé**, et la courbe s'y interrompt au lieu de tomber à hors service. Le badge d'uptime laisse ce temps de côté ; un intervalle qui contient des données compte toujours comme disponible. |
| Uptime des pages de statut et SLO | Les deux sont calculés à partir des statuts des moniteurs : sans faux changement de statut, pas de fausse indisponibilité. |

> [!NOTE]
> Laisser du temps de côté n'est pas le combler. Une ressource n'est jamais affichée comme disponible pour un temps pendant lequel OneUptime ne pouvait pas l'entendre : ce temps n'est tout simplement pas jugé. Dès que OneUptime reçoit de nouveau, une ressource vraiment hors service est jugée, à partir de ce moment, sur ce qu'elle envoie ou n'envoie pas.

## Installations auto-hébergées

### Au démarrage

Pendant qu'un processus OneUptime démarre, il répond à toute requête, sauf à ses vérifications d'état, par `503 Service Unavailable` et `Retry-After: 5`, et un navigateur reçoit une page qui se recharge d'elle-même. Les collecteurs et SDK OpenTelemetry renvoient une telle requête au lieu d'abandonner les données. `/status/ready` échoue tant que le processus n'est pas prêt, si bien que Kubernetes ne lui envoie aucun trafic avant.

### Réplicas workers

Un processus n'enregistre que OneUptime reçoit que si le trafic entrant peut l'atteindre. Si vous exécutez des réplicas qui ne font que traiter des files, sans ingress devant eux, réglez `RECEIVES_INGRESS_TRAFFIC` sur `false` pour eux. Sinon, ils continuent d'enregistrer pendant que tous les réplicas qui reçoivent du trafic sont arrêtés, et cette panne compte de nouveau contre vos ressources. Le chart Helm le règle déjà sur ses pods workers, et un conteneur OneUptime unique n'a besoin de rien.

```yaml title="Conteneur worker"
env:
  - name: RECEIVES_INGRESS_TRAFFIC
    value: "false"
```

### Ce qui est enregistré

OneUptime commence à tenir cet enregistrement quand vous passez à une version qui le contient ; le temps d'avant est jugé comme il l'a toujours été. Tant qu'aucun processus n'enregistre qu'il reçoit, le temps écoulé depuis le dernier enregistrement est traité comme une interruption pendant une heure au plus ; ensuite, le silence compte de nouveau, si bien qu'un enregistrement qui n'est plus écrit ne peut pas masquer longtemps une panne de vos ressources. Quand OneUptime démarre après une absence plus longue, l'heure commence à son démarrage : ses premières vérifications ne considèrent donc rien comme hors ligne pour le temps où il était lui-même absent. Les enregistrements sont conservés 400 jours. Tant que OneUptime ne peut pas les lire, il ne considère rien comme silencieux ou hors ligne, et le journal du serveur dit pourquoi.

Les données en attente ont une limite semblable. La file compte tant que OneUptime y travaille. La télémétrie en attente d'enregistrement compte pendant une heure, et pendant une heure de plus dès que ClickHouse l'accepte de nouveau. Ensuite, les moniteurs jugent sans ce qui attend encore, si bien qu'une file ou une base de données bloquée ne peut pas les faire taire longtemps, et le journal du serveur dit quand ils n'attendent plus la télémétrie.

OneUptime enregistre aussi la télémétrie qu'il a acceptée puis perdue parce que ClickHouse l'a refusée jusqu'à ce que OneUptime abandonne. Ce temps est laissé de côté comme le reste. Les versions antérieures à 18.8.0 gardaient dans Valkey la télémétrie acceptée et les tâches en file : leurs enregistrements peuvent donc aussi dire que la télémétrie y a attendu trop longtemps, que Valkey a perdu ce qu'il contenait, avec les files qui contenaient alors des tâches, ou que les règles de masquage d'un projet n'ont pas pu être lues. Santé OneUptime, dans le tableau de bord admin, affiche les deux enregistrements de la dernière semaine, chaque période avec son début et sa fin, sa durée et sa cause. Sa liste de ce qui demande votre attention, `npm run doctor` et `diagnose.sh` nomment chacune pendant un jour après elle, et le paquet de support contient le dernier mois des deux.

## Étapes suivantes

:::cards
- [Surveillance des hôtes](/docs/monitor/host-monitor) : alerter sur les métriques d'un hôte.
- [Surveillance de serveur / VM](/docs/monitor/server-monitor) : savoir quand l'agent d'un serveur cesse de rendre compte.
- [Surveillance des requêtes entrantes](/docs/monitor/incoming-request-monitor) : transformer un heartbeat en dispositif d'homme mort.
- [Mise à niveau](/docs/installation/upgrading) : mettre à niveau une installation auto-hébergée.
:::
