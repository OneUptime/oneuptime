# Sondes personnalisées

Une sonde personnalisée est un petit agent que vous exécutez dans votre propre réseau. Elle vérifie les moniteurs auxquels vous l'ajoutez, comme des sites web internes, des API et des serveurs derrière votre pare-feu, et envoie les résultats à OneUptime. Elle n'ouvre que des connexions sortantes, en HTTPS : rien dans votre réseau n'a besoin d'accepter des connexions depuis Internet. Pour choisir entre une sonde, un agent, un collecteur et un agent Runbook, consultez [Lequel choisir ?](/docs/introduction/which-one#sonde-agent-collecteur-ou-agent-runbook).

:::cards
- [Fonctionnement](#fonctionnement): Ce que fait la sonde, et comment OneUptime sait qu'elle tourne.
- [Installer une sonde](#installer-une-sonde): La créer dans OneUptime, la lancer avec Docker, Docker Compose ou Kubernetes, et l'ajouter à des moniteurs.
- [Variables d'environnement](#variables-denvironnement): Chaque réglage que la sonde lit, avec sa valeur par défaut.
- [Diagnostiquer une sonde déconnectée](#diagnostiquer-une-sonde-déconnectée): Trouver où s'arrêtent les requêtes de la sonde vers OneUptime.
:::

## Fonctionnement

```mermaid title="Ce que fait une sonde personnalisée"
sequenceDiagram
    participant P as Sonde personnalisée
    participant O as OneUptime
    P->>O: Je tourne<br/>(chaque minute)
    P->>O: Lesquels de mes moniteurs<br/>sont dus ?
    O-->>P: Les moniteurs à vérifier
    Note over P: Vérifie chacun d'eux<br/>sur votre réseau
    P->>O: Envoyer les résultats
    Note over O: Met à jour le statut, ouvre<br/>des incidents ou des alertes
```

- **La sonde se connecte vers l'extérieur.** Chaque requête part de la sonde vers `ONEUPTIME_URL` en HTTPS. Rien ne doit joindre la sonde depuis l'extérieur de votre réseau.
- **Elle ne vérifie que ses propres moniteurs.** La sonde demande à OneUptime les moniteurs auxquels elle est ajoutée, vérifie chacun quand il est dû et renvoie le résultat. OneUptime décide d'après les résultats si le statut d'un moniteur change.
- **OneUptime surveille qu'elle tourne.** Chaque requête de la sonde compte comme un signe de vie, et la sonde en envoie au moins une par minute. Après environ trois minutes sans aucune, la sonde affiche **Déconnecté**, et ses propriétaires sont prévenus. Une sonde sans propriétaire prévient les Propriétaires du projet. Pour être alerté comme pour toute panne, avec un seul incident jusqu'à son retour, ajoutez un [moniteur d'état des sondes](/docs/monitor/probe-status-monitor) : **Surveiller cette sonde**, sur la page de la sonde, en crée un.

## Avant de commencer

- **Le plan Growth, sur OneUptime Cloud.** La création d'une sonde l'exige. Une installation auto-hébergée n'a pas de limites de plan.
- **L'autorisation de créer des sondes.** Les Propriétaires du projet, Administrateurs du projet et Membres du projet l'ont, ainsi que toute personne dont le rôle permet de créer des sondes.
- **Une machine dans le réseau à surveiller.** Elle a besoin de Docker, de Docker Compose ou de Kubernetes, d'une route vers les services que la sonde vérifiera, et d'un accès HTTPS sortant vers `ONEUPTIME_URL`. L'accès HTTPS sortant vers Internet est facultatif : voir [Quand une sonde perd son accès à Internet](#quand-une-sonde-perd-son-accès-à-internet).

## Installer une sonde

:::steps
### Créer la sonde

Ouvrez **Moniteurs → Paramètres → Sondes** et cliquez sur **Créer : Sonde**. Donnez-lui un **Nom** et une **Description** : les deux sont obligatoires. **Plus de champs** contient le **Logo de la sonde**, **Ajouter aux nouveaux moniteurs**, qui fait démarrer chaque nouveau moniteur avec cette sonde sélectionnée, et les **Étiquettes**.

Sur un OneUptime auto-hébergé, un administrateur principal peut plutôt créer une sonde globale, que chaque projet peut utiliser, dans l'Admin Dashboard sous **Paramètres > Sondes globales**. Là, **Ajouter aux nouveaux moniteurs**, sous **Plus de champs**, est activé au départ : les nouveaux moniteurs démarrent avec la sonde sélectionnée, sauf dans un projet qui a désactivé **Ajouter les sondes globales aux nouveaux moniteurs** sur cette page. Pour mettre la sonde sur les moniteurs qui existent déjà, choisissez **Ajouter aux moniteurs existants** dans son menu, qui indique combien de moniteurs cela représente avant d'ajouter la sonde. Elle l'ajoute à chaque moniteur qu'une sonde vérifie, mais pas dans ces projets, ni à un moniteur créé pour un équipement réseau, qui garde la sonde de son équipement. Un moniteur dont quelqu'un a retiré la sonde la retrouve.

### Copier son ID et sa clé

La sonde a besoin de son ID et de sa clé pour se connecter. Pour les copier, ouvrez le menu de la sonde dans le tableau **Sondes personnalisées** et choisissez **Afficher l'ID et la clé**. Toute personne qui voit le tableau peut copier l'ID d'une sonde ; sa clé n'est affichée qu'aux Propriétaires du projet et Administrateurs du projet, qui voient **Afficher l'ID et la clé** là où les autres voient **Afficher l'ID**.

Les Propriétaires du projet et Administrateurs du projet peuvent aussi cliquer sur la sonde : la carte **Set up your Custom Probe** de sa page affiche la commande Docker avec son ID et sa clé déjà renseignés.

### Lancer la sonde

Lancez-la sur la machine choisie, avec l'ID et la clé de la sonde. Si vous hébergez OneUptime vous-même, réglez `ONEUPTIME_URL` sur l'URL de votre installation au lieu de `https://oneuptime.com`.

Chaque instance de OneUptime sert le script d'installation de sa propre version : la commande ci-dessous le télécharge depuis `https://oneuptime.com`, donc sur une instance auto-hébergée, remplacez cette adresse par votre URL. Le script d'installation est d'abord enregistré sous `install.sh`, pour que vous puissiez le lire avant de l'exécuter.

:::tabs
@tab Docker
```bash
docker run --name oneuptime-probe --network host --restart unless-stopped \
  -e PROBE_KEY=<probe-key> \
  -e PROBE_ID=<probe-id> \
  -e ONEUPTIME_URL=https://oneuptime.com \
  -e PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false \
  -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```
@tab Docker Compose
```yaml title="docker-compose.yml"
services:
  oneuptime-probe:
    image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
    container_name: oneuptime-probe
    environment:
      - PROBE_KEY=<probe-key>
      - PROBE_ID=<probe-id>
      - ONEUPTIME_URL=https://oneuptime.com
      - PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false
    network_mode: host
    restart: unless-stopped
```

Démarrez-la ensuite avec `docker compose up -d`.
@tab Kubernetes
Placez d'abord la clé de la sonde dans un Secret, pour que le Deployment ne la contienne pas :

```bash
kubectl create secret generic oneuptime-probe --from-literal=PROBE_KEY=<probe-key>
```

```yaml title="oneuptime-probe.yaml"
apiVersion: apps/v1
kind: Deployment
metadata:
  name: oneuptime-probe
spec:
  selector:
    matchLabels:
      app: oneuptime-probe
  template:
    metadata:
      labels:
        app: oneuptime-probe
    spec:
      enableServiceLinks: false
      containers:
        - name: oneuptime-probe
          image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
          env:
            - name: PROBE_KEY
              valueFrom:
                secretKeyRef:
                  name: oneuptime-probe
                  key: PROBE_KEY
            - name: PROBE_ID
              value: "<probe-id>"
            - name: ONEUPTIME_URL
              value: "https://oneuptime.com"
            - name: PROBE_HOST_IP_ADDRESSES
              valueFrom:
                fieldRef:
                  fieldPath: status.hostIPs
          resources:
            requests:
              memory: 512Mi
            limits:
              memory: 2Gi
          livenessProbe:
            httpGet:
              path: /status/live
              port: 3874
            initialDelaySeconds: 30
            periodSeconds: 15
          readinessProbe:
            httpGet:
              path: /status/ready
              port: 3874
            periodSeconds: 10
```

Appliquez-la ensuite avec `kubectl apply -f oneuptime-probe.yaml`.
@tab install.sh
```bash
curl -fsSL https://oneuptime.com/install/probe -o install.sh
ONEUPTIME_URL=https://oneuptime.com \
  PROBE_ID=<probe-id> \
  PROBE_KEY=<probe-key> \
  bash install.sh
```
:::

Le réseau de l'hôte (`--network host`, `network_mode: host`) permet à la sonde d'utiliser le propre réseau de l'hôte, IPv6 compris. Lisez [Surveiller des destinations IPv6](#surveiller-des-destinations-ipv6) avant de la lancer sans le réseau de l'hôte.

Chaque installation relance la sonde après un plantage et après un redémarrage de son hôte : Docker et Docker Compose avec la politique de redémarrage `unless-stopped`, que le script d'installation définit aussi, et Kubernetes avec son Deployment. Une sonde lancée avec une commande plus ancienne, sans `--restart`, reste arrêtée après un redémarrage : donnez-lui la politique avec `docker update --restart unless-stopped oneuptime-probe`.

Chaque installation lance la sonde depuis l'image de la version qu'exécute cette instance de OneUptime, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`, comme le font le script d'installation et la commande de la page de la sonde : la sonde exécute ainsi chaque vérification que OneUptime lui confie. Cette documentation indique la version de l'instance de OneUptime qui la sert : sur un OneUptime auto-hébergé, ouvrez-la sur ce serveur, ou copiez la commande depuis la page de la sonde.

Sans réseau de l'hôte, comme dans le Deployment Kubernetes ci-dessus ou avec Docker sur un réseau bridge, les vérifications de la sonde quittent la machine depuis l'adresse propre de l'hôte, que la sonde ne peut pas voir depuis son conteneur. `PROBE_HOST_IP_ADDRESSES` lui indique cette adresse, pour qu'[Événements de sécurité](/docs/telemetry/security-events) reconnaisse les interrogations, découvertes et vérifications de moniteurs de la sonde comme son propre travail. Le Deployment Kubernetes la définit depuis `status.hostIPs`, qui contient les deux adresses d'un nœud double pile ; sur un Kubernetes antérieur à 1.29, utilisez `status.hostIP`. Sur un réseau bridge Docker, indiquez vous-même l'adresse de l'hôte, par exemple `-e PROBE_HOST_IP_ADDRESSES=192.168.1.20`.

Le Deployment Kubernetes définit aussi `enableServiceLinks: false`. Sinon, Kubernetes donne à la sonde une variable pour chaque Service de son namespace, et un Service nommé `redis`, `database` ou `clickhouse` lui donne une valeur comme `REDIS_PORT=tcp://10.96.12.7:6379` sous le nom d'un réglage de OneUptime : la sonde l'ignore et le dit dans son journal. Kubernetes redémarre la sonde quand `/status/live` cesse de répondre, et la compte comme prête dès que `/status/ready` indique qu'elle s'est connectée à OneUptime.

Cela exécute tous les types de moniteurs sauf les synthétiques. Pour ceux-là, la sonde a besoin d'un `browser-runner` à côté d'elle, que le script d'installation démarre aussi : voir [Exécuter des moniteurs synthétiques](#exécuter-des-moniteurs-synthétiques).

### Vérifier qu'elle se connecte

En une minute ou deux, le **Statut** de la sonde dans le tableau **Sondes personnalisées** indique **Connecté**. S'il indique toujours **Déconnecté**, le journal de la sonde dit pourquoi : voir [Diagnostiquer une sonde déconnectée](#diagnostiquer-une-sonde-déconnectée).

### Faire vérifier un moniteur par la sonde

Une sonde ne vérifie que les moniteurs auxquels elle est ajoutée. Un nouveau moniteur choisit ses sondes à l'étape **Sondes et intervalle** de **Créer un moniteur**. Pour un moniteur existant, ouvrez-le et allez dans **Configuration → Sondes et intervalle**. La page compte trois cartes :

- **Intervalle de surveillance** : la fréquence à laquelle chacune des sondes du moniteur le vérifie. Choisissez un intervalle et il est enregistré aussitôt. Les moniteurs synthétiques, Custom Code et de certificat SSL sont proposés toutes les 5 minutes ou plus ; un moniteur déjà sur un intervalle plus court, ou sur une planification définie par l'API, la conserve et l'affiche dans la liste.
- **Sondes** : cliquez sur **Ajouter une sonde** et choisissez votre sonde personnalisée. Pour qu'une sonde arrête de vérifier ce moniteur, désactivez-la avec **Modifier** dans le menu de la ligne, ou supprimez la ligne.
- **Accord des sondes** : combien de sondes du moniteur doivent voir le même résultat avant que son statut change, saisi dans la phrase « Changer le statut de ce moniteur quand ... sondes sont d'accord ». Laissez la case vide pour toutes. Seules les sondes activées et connectées participent, donc un nombre plus grand signifie aussi toutes. Une sonde qui n'a pas pu vérifier ce moniteur depuis 15 minutes ou plus, comme une sonde sans navigateur pour un moniteur synthétique, ne participe pas tant qu'elle ne vérifie pas de nouveau le moniteur. Le nombre est enregistré quand vous quittez la case ou appuyez sur **Enter**.

Les moniteurs que les sondes ne vérifient pas (Manuel, Requête entrante, E-mail entrant, Serveur, Équipement réseau et les moniteurs de télémétrie) n'ont pas de page Sondes et intervalle.
:::

> [!TIP]
> Une sonde qui doit vérifier des adresses privées, comme `http://10.0.0.5/health`, a besoin de `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true`. Les sondes refusent les adresses privées tant que vous ne les autorisez pas : voir [Accès au réseau privé](/docs/self-hosted/private-network-access). Si vous n'avez pas besoin de la collecte passive Syslog ou de flux sur les ports de l'hôte, définissez `PROBE_SYSLOG_RECEIVER_ENABLED=false` et `PROBE_NETFLOW_RECEIVER_ENABLED=false` (ou utilisez le script `/install/probe` de votre serveur, qui les désactive par défaut).

## Exécuter des moniteurs synthétiques

La sonde n'a pas de navigateur à elle. Les [moniteurs synthétiques](/docs/monitor/synthetic-monitor) s'exécutent dans un second conteneur à côté d'elle, `browser-runner` (`oneuptime/browser-runner`), qui contient Chromium et Firefox. Sans lui, la sonde vérifie tous les autres types de moniteurs, mais un moniteur synthétique qu'aucune autre sonde ne vérifie n'est pas vérifié du tout : sa page le dit, et ses propriétaires en sont avertis une fois. Le script d'installation démarre un `browser-runner` à côté de la sonde. Avec les autres méthodes, configurez la sonde ainsi :

:::tabs
@tab Docker
Démarrez `browser-runner` :

```bash
docker run --name oneuptime-browser-runner --network host --restart unless-stopped \
  --user 65532:65532 \
  -v oneuptime-browser-runner-key:/run/oneuptime-browser-runner \
  -d oneuptime/browser-runner:{{PROBE_IMAGE_TAG}}
```

Supprimez ensuite la sonde avec `docker rm -f oneuptime-probe`, puis relancez-la avec trois lignes de plus :

```bash
docker run --name oneuptime-probe --network host --restart unless-stopped \
  -v oneuptime-browser-runner-key:/run/oneuptime-browser-runner:ro \
  -e PROBE_BROWSER_RUNNER_URL=http://127.0.0.1:4100 \
  -e PROBE_BROWSER_RUNNER_KEY_FILE=/run/oneuptime-browser-runner/key \
  -e PROBE_KEY=<probe-key> \
  -e PROBE_ID=<probe-id> \
  -e ONEUPTIME_URL=https://oneuptime.com \
  -e PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false \
  -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```
@tab Docker Compose
```yaml title="docker-compose.yml"
services:
  oneuptime-probe:
    image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
    container_name: oneuptime-probe
    environment:
      - PROBE_KEY=<probe-key>
      - PROBE_ID=<probe-id>
      - ONEUPTIME_URL=https://oneuptime.com
      - PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false
      - PROBE_BROWSER_RUNNER_URL=http://127.0.0.1:4100
      - PROBE_BROWSER_RUNNER_KEY_FILE=/run/oneuptime-browser-runner/key
    volumes:
      - browser-runner-key:/run/oneuptime-browser-runner:ro
    network_mode: host
    restart: unless-stopped

  browser-runner:
    image: oneuptime/browser-runner:{{PROBE_IMAGE_TAG}}
    user: "65532:65532"
    volumes:
      - browser-runner-key:/run/oneuptime-browser-runner
    network_mode: host
    restart: unless-stopped

volumes:
  browser-runner-key:
```

Démarrez ensuite les deux avec `docker compose up -d`.
@tab Kubernetes
Ajoutez `browser-runner` au pod de la sonde dans `oneuptime-probe.yaml`, et ces lignes au conteneur propre à la sonde :

```yaml title="oneuptime-probe.yaml"
spec:
  template:
    spec:
      containers:
        - name: oneuptime-probe
          env:
            - name: PROBE_BROWSER_RUNNER_URL
              value: "http://127.0.0.1:4100"
            - name: PROBE_BROWSER_RUNNER_KEY_FILE
              value: "/run/oneuptime-browser-runner/key"
          volumeMounts:
            - name: browser-runner-key
              mountPath: /run/oneuptime-browser-runner
              readOnly: true
        - name: browser-runner
          image: oneuptime/browser-runner:{{PROBE_IMAGE_TAG}}
          securityContext:
            runAsUser: 65532
            runAsGroup: 65532
          resources:
            requests:
              memory: 256Mi
            limits:
              memory: 2Gi
          volumeMounts:
            - name: browser-runner-key
              mountPath: /run/oneuptime-browser-runner
      volumes:
        - name: browser-runner-key
          emptyDir:
            medium: Memory
```

Appliquez-le ensuite avec `kubectl apply -f oneuptime-probe.yaml`. Avec sa limite de mémoire de 2Gi, `browser-runner` exécute une vérification synthétique à la fois : [Surveillance synthétique](/docs/monitor/synthetic-monitor#limites) dit ce qu'il faut pour en exécuter davantage à la fois.
@tab install.sh
Le script d'installation démarre les deux. Pour une sonde installée avant OneUptime 18.8, relancez `install.sh` avec le même ID et la même clé : il ajoute `browser-runner` et garde les réglages du `.env` de la sonde.
:::

`browser-runner` n'écoute que sur `127.0.0.1` et n'accepte une vérification qu'avec la clé qu'il écrit dans le dossier partagé à chaque démarrage : seule la sonde peut donc l'utiliser. Il s'exécute sous l'utilisateur de la sonde, `65532`, pour que la sonde puisse lire la clé.

Si un autre programme utilise le port 4100, comme sur un serveur qui exécute OneUptime lui-même, donnez à `PORT` de `browser-runner` un port libre, et le même port dans `PROBE_BROWSER_RUNNER_URL`. Le script d'installation prend `PROBE_BROWSER_RUNNER_PORT`. Si la sonde passe [par un proxy](#passer-par-un-proxy), donnez à `browser-runner` les mêmes `HTTP_PROXY_URL`, `HTTPS_PROXY_URL` et `NO_PROXY` : ses navigateurs passent aussi par le proxy.

:::details Une deuxième sonde globale avec Docker Compose
Docker Compose démarre un `browser-runner`, pour `probe-1`. Si vous exécutez aussi `probe-2` de `docker-compose.base.yml`, donnez-lui le sien dans `docker-compose.override.yml`, puis lancez `npm start` :

```yaml title="docker-compose.override.yml"
services:
  probe-2:
    image: oneuptime/probe:${APP_TAG}
    extends:
      file: ./docker-compose.base.yml
      service: probe-2
    environment:
      PROBE_BROWSER_RUNNER_URL: http://127.0.0.1:4101
      PROBE_BROWSER_RUNNER_KEY_FILE: /run/oneuptime-browser-runner/key
    volumes:
      - browser-runner-2-key:/run/oneuptime-browser-runner

  browser-runner-2:
    image: oneuptime/browser-runner:${APP_TAG}
    extends:
      file: ./docker-compose.base.yml
      service: browser-runner
    environment:
      PORT: 4101
    volumes:
      - browser-runner-2-key:/run/oneuptime-browser-runner

volumes:
  browser-runner-2-key:
```
:::

## Ce qu'il faut à une sonde pour pinguer

L'image de la sonde s'exécute avec l'utilisateur `65532`, pas en root. Docker, et Kubernetes avec la plupart des environnements d'exécution de conteneurs, donne à un conteneur la capacité `NET_RAW`, et l'image la transmet à `ping`, à la découverte du réseau et aux captures de paquets. Une sonde démarrée avec l'une des commandes ci-dessus n'a besoin de rien de plus.

Une sonde qui ne peut pas pinguer le dit sur sa page, sous **Auto-vérifications**, avec la raison. Il lui faut l'un de ces éléments :

- **La capacité `NET_RAW`.** Ajoutez-la avec `--cap-add NET_RAW` dans Docker, `cap_add` dans Docker Compose ou `securityContext.capabilities.add` dans Kubernetes. Avec une version de Docker antérieure à 26, retirez `no-new-privileges` : cette option prive de la capacité tout utilisateur autre que root.
- **Un `net.ipv4.ping_group_range` qui inclut son utilisateur.** Avec le réseau de l'hôte, c'est la valeur de l'hôte qui compte : `sudo sysctl -w net.ipv4.ping_group_range="0 2147483647"`. Dans Kubernetes, réglez-le sous `securityContext.sysctls` du pod de la sonde. Cela suffit pour les moniteurs Ping et IP et pour la découverte, pas pour les captures de paquets.

Un récepteur sur un port inférieur à 1024, comme UDP 162 pour les traps SNMP, a besoin de la même façon de la capacité `NET_BIND_SERVICE`, ou d'un `net.ipv4.ip_unprivileged_port_start` qui ne dépasse pas ce port.

## Mettre à jour une sonde

Une sonde exécute la version de l'image depuis laquelle elle a été lancée. Pour la mettre à jour, relancez-la avec le même ID et la même clé de sonde depuis l'image de la version qu'exécute OneUptime, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`. L'image `oneuptime/probe:release` est toujours la version la plus récente, qui peut être plus récente qu'un OneUptime auto-hébergé.

Une sonde d'un serveur qui suit le canal stable peut plutôt exécuter `oneuptime/probe:stable`, la version stable la plus récente : voir [Canaux de version](/docs/installation/upgrading#canaux-de-version).

Le [`browser-runner`](#exécuter-des-moniteurs-synthétiques) placé à côté d'une sonde vient de la même version : mettez à jour `oneuptime/browser-runner` avec la sonde, de la même façon. `update.sh` met les deux à jour.

:::tabs
@tab Docker
```bash
docker pull oneuptime/probe:{{PROBE_IMAGE_TAG}}
docker rm -f oneuptime-probe
```

Exécutez ensuite à nouveau la commande de [Lancer la sonde](#lancer-la-sonde).
@tab Docker Compose

Réglez l'`image` de la sonde dans `docker-compose.yml` sur `oneuptime/probe:{{PROBE_IMAGE_TAG}}`, puis :

```bash
docker compose pull oneuptime-probe
docker compose up -d oneuptime-probe
```
@tab Kubernetes
```bash
kubectl set image deployment/oneuptime-probe oneuptime-probe=oneuptime/probe:{{PROBE_IMAGE_TAG}}
```

Écrivez la même image dans `oneuptime-probe.yaml`, pour qu'appliquer de nouveau le fichier la conserve.
@tab install.sh
```bash
./oneuptime-probe/update.sh
```

`update.sh` se trouve dans le dossier de la sonde, `./oneuptime-probe` sauf si vous définissez `ONEUPTIME_PROBE_DIR`. Il demande à OneUptime quelle version il exécute, lance la sonde depuis l'image de cette version et écrit la version dans le `.env` de la sonde. Quand OneUptime ne peut pas être joint, il ne change rien et le dit. Pour une sonde installée avant que le script d'installation n'écrive `update.sh`, exécutez de nouveau `install.sh` avec le même ID et la même clé.

Pour garder la sonde sur la version de OneUptime sans que personne n'exécute `update.sh`, définissez `ONEUPTIME_PROBE_DAILY_UPDATE=true` quand vous exécutez `install.sh` : il ajoute `update.sh` à la crontab de l'utilisateur qui l'exécute, une fois par jour.
:::

La page de la sonde indique la version qu'elle exécute, sous **Statut de la sonde**. Une sonde antérieure à 17.1.0 ne peut pas produire les codes d'un [secret de code à usage unique](/docs/monitor/monitor-secrets#se-connecter-avec-un-code-à-usage-unique) : sa page le signale, tout comme le formulaire d'un moniteur qu'elle vérifie. Il en va de même pour une sonde trop ancienne pour envoyer le corps de requête d'un moniteur API qui est un tableau JSON, une valeur unique ou du texte, ou pour demander la [réponse LDAP](/docs/monitor/port-monitor#serveurs-dannuaire) qu'exige un moniteur de port.

Une sonde sur une version plus récente que OneUptime, comme une sonde lancée depuis `oneuptime/probe:release` avant qu'un OneUptime auto-hébergé ne soit mis à niveau vers cette version, l'indique aussi sur sa page, avec l'image de la version de OneUptime depuis laquelle la lancer.

Lorsqu'une sonde prend une version majeure de retard ou plus sur OneUptime, ses propriétaires sont prévenus une fois, avec ce qui lui manque et un lien vers cette section ; une sonde sans propriétaire prévient les Propriétaires du projet. Ils ne sont prévenus à nouveau que lorsqu'elle prend du retard sur une version majeure plus récente, ou qu'elle reprend du retard après avoir été mise à jour. Chacun choisit comment il en est informé avec **Sonde en retard d'une version majeure**, sous **Paramètres utilisateur → Paramètres de notification** : par défaut, par e-mail. Une sonde en retard seulement de versions mineures l'indique sur sa page, et personne n'est prévenu.

## Ce qu'une sonde envoie quand elle se signale

Chaque requête que la sonde envoie porte son ID et sa clé, la version qu'elle exécute et ce qu'elle sait faire, et une fois par minute elle se signale avec les adresses sous lesquelles elle se connaît et ce qui s'est mal passé chez elle depuis son dernier signalement. Rien d'autre sur votre réseau n'est envoyé, au-delà des résultats de ses vérifications et de ce que disent ses avertissements et ses erreurs.

Chaque requête nomme aussi la sonde et sa version dans l'en-tête `User-Agent`, par exemple `OneUptime-Probe/19.0.0`. Un pare-feu devant un OneUptime auto-hébergé peut laisser passer les sondes grâce à ce nom : voir [Laisser passer les sondes, les agents et la CLI à travers un pare-feu](/docs/installation/docker-compose#laisser-passer-les-sondes-les-agents-et-la-cli-à-travers-un-pare-feu).

| Champ | Envoyé | Ce qu'en fait OneUptime |
| --- | --- | --- |
| `probeVersion` | À chaque requête | Garde la version qu'exécute la sonde. Sa page et **Sondes personnalisées** indiquent quand elle est plus ancienne que OneUptime, et ses propriétaires sont prévenus une fois quand elle prend une version majeure de retard. |
| `probeCapabilities` | À chaque requête | Ne confie à la sonde que le travail qu'elle sait faire. Une vérification qui demande une sonde plus récente échoue, avec une phrase qui dit de la mettre à jour. |
| `probeInterfaceAddresses` | Une fois par minute | Garde les adresses des interfaces réseau de la sonde, et celles que lui donne `PROBE_HOST_IP_ADDRESSES`. [Événements de sécurité](/docs/telemetry/security-events) reconnaît grâce à elles les interrogations, découvertes et vérifications de moniteurs de la sonde dans vos flux réseau, et la liste de blocage ne les bloque jamais. Les adresses de bouclage, link-local et multicast sont laissées de côté. |
| `recentProblems` | Avec un signalement, quand il y a du nouveau | Garde 24 heures, dans Valkey seulement, les avertissements et erreurs que la sonde a journalisés (les 50 derniers au plus), chaque fois qu'elle n'a pas pu joindre OneUptime, et les réglages qu'elle a affichés au démarrage, envoyés une fois puis toutes les heures. Les clés et mots de passe sont masqués, comme dans son journal. Sa page les montre sous **Problèmes récents** et **Paramètres de démarrage** aux Propriétaires du projet et aux Administrateurs du projet. Non envoyé quand la sonde a été lancée avec `PROBE_SEND_RECENT_LOGS=false`. |

OneUptime garde aussi l'adresse depuis laquelle la sonde se signale, telle qu'il la voit : le NAT de votre réseau, s'il en a un. La page de la sonde montre les deux sous **Statut de la sonde**, comme **Adresse de signalement** et **Adresses des interfaces**, à quiconque peut lire la sonde, et aucune des deux pour une sonde qui ne s'est pas encore signalée.

Ce qu'une sonde dit de ses propres adresses n'engage qu'elle, et quiconque détient sa clé pourrait annoncer n'importe quelle adresse. Événements de sécurité ne met donc jamais de trafic de côté pour sa seule adresse : chaque hôte et chaque port atteints doivent aussi être de ceux que la sonde doit atteindre, et tout ce qui va au-delà est signalé, en nommant la sonde.

## Passer par un proxy

Si la sonde doit passer par un proxy pour joindre OneUptime ou les sites qu'elle vérifie, donnez-lui l'adresse du proxy :

| Variable | Ce qu'elle fait |
| --- | --- |
| `HTTPS_PROXY_URL` | Le proxy des adresses HTTPS, dont OneUptime lui-même et la plupart des sites. |
| `HTTP_PROXY_URL` | Le proxy des adresses en HTTP simple. |
| `NO_PROXY` | Les hôtes que la sonde joint directement, séparés par des virgules. |

Écrivez l'adresse d'un proxy sous la forme `http://proxy.example.com:8080`, ou `http://username:password@proxy.example.com:8080` lorsqu'il demande un nom d'utilisateur et un mot de passe. La plupart des proxys servent les deux sortes d'adresses : réglez donc les deux variables sur la même URL.

:::tabs
@tab Docker
```bash
docker run --name oneuptime-probe --network host --restart unless-stopped \
  -e PROBE_KEY=<probe-key> \
  -e PROBE_ID=<probe-id> \
  -e ONEUPTIME_URL=https://oneuptime.com \
  -e PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false \
  -e HTTP_PROXY_URL=http://proxy.example.com:8080 \
  -e HTTPS_PROXY_URL=http://proxy.example.com:8080 \
  -e NO_PROXY=localhost,.internal.example.com \
  -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```
@tab Docker Compose
```yaml title="docker-compose.yml"
services:
  oneuptime-probe:
    image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
    container_name: oneuptime-probe
    environment:
      - PROBE_KEY=<probe-key>
      - PROBE_ID=<probe-id>
      - ONEUPTIME_URL=https://oneuptime.com
      - PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false
      - HTTP_PROXY_URL=http://proxy.example.com:8080
      - HTTPS_PROXY_URL=http://proxy.example.com:8080
      - NO_PROXY=localhost,.internal.example.com
    network_mode: host
    restart: unless-stopped
```
@tab Kubernetes
```yaml title="oneuptime-probe.yaml"
apiVersion: apps/v1
kind: Deployment
metadata:
  name: oneuptime-probe
spec:
  selector:
    matchLabels:
      app: oneuptime-probe
  template:
    metadata:
      labels:
        app: oneuptime-probe
    spec:
      enableServiceLinks: false
      containers:
        - name: oneuptime-probe
          image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
          env:
            - name: PROBE_KEY
              valueFrom:
                secretKeyRef:
                  name: oneuptime-probe
                  key: PROBE_KEY
            - name: PROBE_ID
              value: "<probe-id>"
            - name: ONEUPTIME_URL
              value: "https://oneuptime.com"
            - name: HTTP_PROXY_URL
              value: "http://proxy.example.com:8080"
            - name: HTTPS_PROXY_URL
              value: "http://proxy.example.com:8080"
            - name: NO_PROXY
              value: "localhost,.internal.example.com"
            - name: PROBE_HOST_IP_ADDRESSES
              valueFrom:
                fieldRef:
                  fieldPath: status.hostIPs
          resources:
            requests:
              memory: 512Mi
            limits:
              memory: 2Gi
          livenessProbe:
            httpGet:
              path: /status/live
              port: 3874
            initialDelaySeconds: 30
            periodSeconds: 15
          readinessProbe:
            httpGet:
              path: /status/ready
              port: 3874
            periodSeconds: 10
```
:::

Ce qui passe par le proxy :

- **Les propres requêtes de la sonde vers OneUptime.**
- **Les vérifications HTTP des moniteurs** : les moniteurs Website, API, Page de statut externe, de certificat SSL, synthétiques et de domaine. Les moniteurs de certificat SSL et synthétiques utilisent `HTTPS_PROXY_URL`, ou `HTTP_PROXY_URL` quand seule celle-ci est définie. Les requêtes des moniteurs Custom Code partent directement, sans passer par le proxy.
- **Pas les autres vérifications.** Ping, Port, DNS, SNMP et les autres vérifications qui ne sont pas en HTTP se connectent directement.

Une entrée de `NO_PROXY` est un nom d'hôte (`api.internal`), un domaine précédé d'un point ou de `*.` pour chaque nom en dessous (`.internal.example.com`), l'un ou l'autre avec un `:port`, une adresse (`10.0.0.5`, `fd00::5`), une plage d'adresses (`10.0.0.0/8`, `fd00::/8`), ou `*` pour tout. Une plage correspond à un moniteur dont l'URL contient une adresse de cette plage, pas à un nom d'hôte qui s'y résout : listez aussi ces noms. Chaque moniteur lit la liste de la même façon, et la sonde journalise au démarrage un avertissement pour chaque entrée qu'elle ne peut pas lire, et qu'elle ignore. Les noms en minuscules `http_proxy`, `https_proxy` et `no_proxy`, ainsi que `HTTP_PROXY` et `HTTPS_PROXY`, fonctionnent aussi.

## Surveiller des destinations IPv6

Une sonde ne peut surveiller une destination IPv6 que si son propre réseau a l'IPv6 :

- **Docker avec `--network host`, ou Compose avec `network_mode: host`** (les configurations ci-dessus) : la sonde partage le réseau de l'hôte, elle a donc l'IPv6 exactement quand l'hôte l'a.
- **Un réseau bridge Docker** (ce que vous obtenez sans le réseau de l'hôte) : pas d'IPv6, sauf si l'IPv6 est activé pour ce réseau (voir plus bas).
- **Kubernetes** : les pods n'ont l'IPv6 que sur un cluster double pile ou uniquement IPv6.

Pour vérifier, envoyez un ping à une adresse IPv6 publique depuis l'intérieur de la sonde :

:::tabs
@tab Docker
```bash
docker exec oneuptime-probe ping -6 -c 1 2001:4860:4860::8888
```
@tab Kubernetes
```bash
kubectl exec deploy/oneuptime-probe -- ping -6 -c 1 2001:4860:4860::8888
```
:::

`1 received` signifie que la sonde peut joindre des destinations IPv6. Si la sonde n'a pas d'IPv6 utilisable, `ping` échoue aussitôt et l'erreur dit pourquoi :

| Erreur | Ce qu'elle signifie |
| --- | --- |
| `Network is unreachable` | Le réseau de la sonde n'a pas de route IPv6 : un réseau bridge Docker sans IPv6, un cluster Kubernetes uniquement IPv4, ou un hôte sans connectivité IPv6. |
| `Cannot assign requested address` | L'IPv6 est désactivé dans l'espace de noms réseau de la sonde. Vérifiez `net.ipv6.conf.all.disable_ipv6` et `net.ipv6.conf.lo.disable_ipv6` : dans [un conteneur qui partage le réseau de la sonde](#tester-depuis-lintérieur-de-la-sonde), `cat /proc/sys/net/ipv6/conf/all/disable_ipv6` affiche `1` quand il est désactivé. Avec le réseau de l'hôte, ce sont les réglages de l'hôte. |
| `Address family not supported by protocol` | Le noyau a été démarré avec `ipv6.disable=1`, la machine n'a donc pas d'IPv6 du tout. Retirez-le de la ligne de commande du noyau et redémarrez, ou exécutez la sonde sur une autre machine. |

Dans chacun de ces cas, rien n'a été envoyé à la destination : la sonde ne peut donc pas savoir si elle fonctionne. La vérification échoue quand même, mais la raison de l'échec d'un moniteur Ping désigne la sonde au lieu de dire que la destination n'a pas répondu :

```text
This probe cannot send IPv6 traffic (ping6: connect: Cannot assign requested address), so 2001:db8::1 was never contacted. The probe has no usable IPv6 address or route; this says nothing about whether 2001:db8::1 is up. Monitor IPv6 destinations from a probe that has IPv6 connectivity.
```

Le chemin réseau enregistré avec l'échec indique `Traceroute could not run: this probe cannot send IPv6 traffic (...)`. Réparez le réseau de la sonde, ou déplacez le moniteur vers une sonde qui a l'IPv6.

### L'IPv6 sans le réseau de l'hôte

Si vous ne pouvez pas utiliser le réseau de l'hôte, rattachez la sonde à un réseau Docker où l'IPv6 est activé. L'hôte lui-même doit toujours avoir l'IPv6.

```bash
docker network create --ipv6 oneuptime-probe-ipv6
docker run --name oneuptime-probe --network oneuptime-probe-ipv6 --restart unless-stopped -e PROBE_KEY=<probe-key> -e PROBE_ID=<probe-id> -e ONEUPTIME_URL=https://oneuptime.com -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```

Docker Engine 27 et les versions suivantes choisissent un sous-réseau IPv6 pour le réseau et masquent l'IPv6 sortant de la sonde derrière l'adresse de l'hôte. Les versions plus anciennes ont besoin d'un sous-réseau IPv6 explicite (par exemple `docker network create --ipv6 --subnet fd00:0:0:1::/64 oneuptime-probe-ipv6`) et de `"ip6tables": true` avec `"experimental": true` dans `/etc/docker/daemon.json`. Avec Docker Compose, retirez `network_mode: host` et définissez `enable_ipv6: true` sur le réseau de la sonde.

## Recherches de noms NetBIOS dans les scans de découverte

Un [scan de découverte réseau](/docs/monitor/network-device-monitor) avec **Rechercher les noms Windows (NetBIOS)** activé envoie depuis la sonde des requêtes de nom NetBIOS (NBSTAT) à chaque hôte qui n'a pas de nom système SNMP. Pour les scans qui l'utilisent, autorisez ce trafic :

- **Les hôtes interrogés :** tous les hôtes découverts qui n'ont pas de nom système SNMP, et seulement à des adresses privées (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`) ou de NAT de niveau opérateur (`100.64.0.0/10`). Les adresses publiques ne sont jamais interrogées. Les hôtes qui n'ont pas non plus de nom DNS inverse (PTR) sont interrogés d'abord, puis ceux qui en ont un.
- **Sortant :** de l'UDP depuis un port source éphémère (aléatoire, élevé) de la sonde vers le port UDP 137 de ces hôtes. Les réglages de proxy ci-dessus ne s'y appliquent pas.
- **Entrant :** les réponses, depuis le port UDP 137 de chaque hôte vers ce port éphémère. Un pare-feu à états les autorise automatiquement. Sans elles, les hôtes restent nommés par leur adresse IP.

La recherche n'a besoin d'aucune capacité de conteneur supplémentaire et fonctionne depuis le réseau des pods Kubernetes. Elle interroge au plus 2 000 hôtes par scan (`PROBE_DISCOVERY_NETBIOS_MAX_HOSTS` porte ce chiffre à 4 000), envoie une requête de plus à chaque hôte sans réponse, cadence les requêtes à environ 100 par seconde et s'arrête à une limite de temps dimensionnée sur ce travail - environ 54 secondes pour une recherche complète de 2 000 hôtes, et jamais plus de deux minutes. Les sondes globales n'envoient jamais de requêtes NetBIOS, quoi que dise le scan : lancez donc les scans qui ont besoin des noms NetBIOS depuis une sonde personnalisée. L'option est activée pour les nouveaux scans. Des requêtes NBSTAT vers de nombreux hôtes peuvent déclencher des règles de détection d'intrusion : désactivez-la sur les scans des réseaux où cela compte, ou prévenez d'abord votre équipe sécurité.

## Variables d'environnement

La sonde lit ses réglages dans son environnement au démarrage : modifiez-en un, puis redémarrez la sonde. Un nombre que la sonde ne sait pas lire, ou qui sort de la plage qu'une variable accepte, est ignoré et la valeur par défaut s'applique ; les limites de capture de paquets sont ramenées dans leur plage à la place.

### Obligatoires

| Variable | Ce que c'est |
| --- | --- |
| `PROBE_KEY` | La clé de la sonde, obtenue avec **Afficher l'ID et la clé**. Sans elle, la sonde s'arrête au démarrage. |
| `PROBE_ID` | L'ID de la sonde, obtenu avec **Afficher l'ID et la clé**. Sans lui, la sonde s'arrête au démarrage. |
| `ONEUPTIME_URL` | Où se trouve OneUptime : `https://oneuptime.com`, ou l'URL de votre propre installation. Sans elle, la sonde s'arrête au démarrage. |

### Vérification des moniteurs

| Variable | Défaut | Ce qu'elle fait |
| --- | --- | --- |
| `PROBE_MONITORING_WORKERS` | `10` | Combien de lots de moniteurs la sonde vérifie à la fois. |
| `PROBE_MONITOR_FETCH_LIMIT` | `50` | Combien de moniteurs compte un lot. |
| `PROBE_MONITOR_RETRY_LIMIT` | `3` | Nouvelles tentatives après la première tentative d'une vérification échouée, utilisées quand une étape ne fixe pas son propre nombre, soit jusqu'à 4 tentatives. `0` désactive les nouvelles tentatives. |
| `PROBE_MONITOR_CHECK_TIMEOUT_IN_MS` | `900000` | Délai pour vérifier un moniteur. Une vérification qui n'est pas terminée à ce moment-là a échoué, et le moniteur est vérifié de nouveau au cycle suivant. La valeur par défaut augmente quand le délai des scripts synthétiques est relevé, pour qu'un script ne soit jamais interrompu. |
| `PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Délai des scripts des moniteurs synthétiques, en millisecondes. |
| `PROBE_BROWSER_RUNNER_URL` | aucun | L'adresse où répond le `browser-runner` de la sonde, par exemple `http://127.0.0.1:4100`. Sans elle, la sonde n'exécute aucun moniteur synthétique. Voir [Exécuter des moniteurs synthétiques](#exécuter-des-moniteurs-synthétiques). |
| `PROBE_BROWSER_RUNNER_KEY_FILE` | aucun | Le fichier dans lequel `browser-runner` écrit sa clé. La sonde envoie la clé avec chaque vérification. |
| `PROBE_BROWSER_RUNNER_KEY` | aucun | La clé elle-même, pour une sonde et un `browser-runner` qui ne partagent aucun dossier : donnez la même aux deux. |
| `PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED` | `false` | Un réglage de `browser-runner` : mettez-le sur `true` là-bas pour exécuter Chromium, dans les moniteurs synthétiques, dans son propre bac à sable. Ne l'activez que si son conteneur tourne avec un profil seccomp qui autorise le bac à sable, comme celui de Playwright : sans lui, Chromium ne peut pas démarrer. Tant qu'il est désactivé, `browser-runner` écrit un avertissement dans son journal au démarrage. |
| `PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE` | `16` | Nombre maximal d'exécutions de moniteurs synthétiques en attente d'un emplacement de navigateur sur cette sonde avant qu'elle cesse d'en réclamer davantage, minimum 1. Par défaut, quatre fois la concurrence synthétique de la sonde (au moins 4). |
| `PROBE_CUSTOM_CODE_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Délai des scripts des moniteurs Custom Code, en millisecondes. |
| `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` | `false` | Réglez sur `true` pour permettre aux moniteurs Website, API, Page de statut externe et Custom Code de cette sonde de joindre des adresses privées. Voir [Accès au réseau privé](/docs/self-hosted/private-network-access). |
| `PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED` | `true` | Les moniteurs Certificat SSL, Website et API de cette sonde demandent à l'émetteur d'un certificat s'il a révoqué le certificat, comme le font les navigateurs. Réglez sur `false` pour ne plus demander, par exemple sur une sonde sans accès à Internet. Un émetteur que la sonde ne peut pas joindre n'est jamais pris pour une révocation : la sonde attend quelques secondes chaque répondeur qu'elle ne peut pas joindre, environ une fois toutes les 5 minutes. Voir [Surveillance de certificat SSL](/docs/monitor/ssl-certificate-monitor). |
| `PROBE_CRL_CACHE_MAX_MB` | `64` | Mémoire, en mégaoctets, dans laquelle cette sonde conserve les listes de révocation de certificats (CRL), minimum 1. Chaque CRL est conservée jusqu'à la prochaine mise à jour de son émetteur, une heure au plus, puis n'est téléchargée à nouveau que si elle a changé. Si les CRL utilisées par vos moniteurs ne tiennent pas, la sonde en télécharge certaines avant leur échéance et journalise un avertissement au plus une fois par heure. |
| `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` | `25` | Nombre d'appareils réseau que la sonde interroge à la fois. Augmentez-le pour une sonde qui interroge de nombreux appareils. |
| `PROBE_MAX_CONCURRENT_TRACEROUTES` | `8` | Nombre maximal de traceroutes que la sonde lance à la fois après des vérifications de moniteurs réseau en échec, de 1 à 64. |
| `PROBE_HOLD_RESULTS_WHEN_OFFLINE` | `true` | Réglez sur `false` pour signaler chaque vérification en échec d'une adresse publique pendant que la sonde a perdu l'accès à Internet qu'elle avait, au lieu de retenir son résultat jusqu'au retour de la sonde. Voir [Quand une sonde perd son accès à Internet](#quand-une-sonde-perd-son-accès-à-internet). |
| `PROBE_INTERNET_ACCESS_CHECK_ENABLED` | `true` | Réglez sur `false` dans un réseau sans accès à Internet : la sonde ne demande alors à aucun site sur Internet si elle est en ligne, et signale chaque vérification en échec telle quelle. Voir [Quand une sonde perd son accès à Internet](#quand-une-sonde-perd-son-accès-à-internet). |

Les limites dans lesquelles tourne un moniteur synthétique (combien tournent à la fois, leur mémoire et leur disque) figurent sur la page [Surveillance synthétique](/docs/monitor/synthetic-monitor).

### Dialogue avec OneUptime

| Variable | Défaut | Ce qu'elle fait |
| --- | --- | --- |
| `HTTP_PROXY_URL`, `HTTPS_PROXY_URL`, `NO_PROXY` | aucun | Les réglages du proxy : voir [Passer par un proxy](#passer-par-un-proxy). |
| `PROBE_API_REQUEST_TIMEOUT_IN_MS` | `45000` | Délai de chaque requête que la sonde envoie à OneUptime. |
| `PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS` | `10000` | Journaliser un avertissement pour les requêtes vers OneUptime plus lentes que cela. |
| `PROBE_HOST_IP_ADDRESSES` | aucun | Les adresses IP de l'hôte, séparées par des virgules, pour une sonde sans réseau de l'hôte : listées à côté de celles de la sonde chaque fois qu'elle se signale. Voir [Lancer la sonde](#lancer-la-sonde). |
| `PROBE_INGEST_BATCH_SIZE` | `50` | Nombre maximal de résultats de vérification regroupés par la sonde dans une requête par lot vers OneUptime, de 1 à 200. |
| `PROBE_INGEST_FLUSH_INTERVAL_MS` | `300` | Attente maximale en millisecondes avant que la sonde n'envoie un lot partiel de résultats, de 0 à 10000. |
| `PROBE_INGEST_MAX_QUEUE_SIZE` | `2000` | Nombre maximal de résultats non envoyés conservés en mémoire sur la sonde lorsque OneUptime est occupé ou injoignable, de 1 à 50000. Ensemble, ils occupent au plus 256 Mo. |
| `PROBE_NETWORK_DEVICE_INGEST_BATCH_SIZE` | `25` | Nombre maximal de résultats d'interrogation d'équipements réseau regroupés par la sonde dans une requête par lot vers OneUptime, de 1 à 100. |
| `PROBE_NETWORK_DEVICE_INGEST_FLUSH_INTERVAL_MS` | `500` | Attente maximale en millisecondes avant que la sonde n'envoie un lot partiel de résultats d'équipements réseau, de 0 à 10000. |
| `PROBE_NETWORK_DEVICE_INGEST_MAX_QUEUE_SIZE` | `1000` | Nombre maximal de résultats d'équipements réseau non envoyés conservés en mémoire sur la sonde lorsque OneUptime est occupé, de 1 à 20000. Ensemble, ils occupent au plus 256 Mo. |
| `PROBE_SEND_RECENT_LOGS` | `true` | Réglez sur `false` pour n'envoyer avec ses signalements aucun des avertissements et erreurs que la sonde journalise, ni les moments où elle n'a pas pu joindre OneUptime, ni ses paramètres de démarrage : ils restent dans son propre journal. Voir [Ce qu'une sonde envoie quand elle se signale](#ce-quune-sonde-envoie-quand-elle-se-signale). |

Pour les sondes qu'un OneUptime auto-hébergé fait tourner, `PROBE_SEND_RECENT_LOGS` est `GLOBAL_PROBE_1_SEND_RECENT_LOGS` dans `config.env` avec Docker Compose (`GLOBAL_PROBE_2_SEND_RECENT_LOGS` pour la sonde nommée par `GLOBAL_PROBE_2_NAME`), ou `probes.<name>.sendRecentLogs` dans les valeurs du chart Helm.

### Découverte réseau

| Variable | Défaut | Ce qu'elle fait |
| --- | --- | --- |
| `PROBE_DISCOVERY_SCAN_TIMEOUT_IN_MS` | `5400000` (90 minutes) | Délai d'un balayage de découverte réseau, après lequel il est abandonné et le scan signalé en échec. |
| `PROBE_DISCOVERY_PROGRESS_INTERVAL_IN_MS` | `30000` | À quelle fréquence un balayage de découverte en cours envoie les hôtes trouvés jusque-là, pour qu'un long scan montre sa progression et que ses équipements puissent être importés avant la fin. Minimum `5000`. |
| `PROBE_DISCOVERY_SCAN_CONCURRENCY` | `0` | Nombre fixe d'adresses qu'un balayage de découverte sonde à la fois. Laissez-la vide (ou à `0`) pour la dimensionner d'après la cible du scan, ce que vous voulez sauf si le conteneur de la sonde est inhabituellement petit ou inhabituellement grand. |
| `PROBE_DISCOVERY_REVERSE_DNS_BUDGET_IN_MS` | `0` | Limite de temps, en millisecondes, pour rechercher les noms DNS inverses (PTR) des hôtes trouvés par un balayage. Voir ci-dessous. |
| `PROBE_DISCOVERY_NETBIOS_MAX_HOSTS` | `0` | Combien d'hôtes la recherche NetBIOS d'un scan peut interroger. Voir ci-dessous. |
| `PROBE_DISCOVERY_MAX_CONCURRENT_SCANS` | `4` | Nombre maximal de scans de découverte indépendants exécutés en même temps sur cette sonde, de 1 à 16. Voir ci-dessous. |

`PROBE_DISCOVERY_REVERSE_DNS_BUDGET_IN_MS` : laissez-la vide (ou à `0`) pour dimensionner la limite d'après le nombre d'hôtes : 60 secondes jusqu'à environ 860 hôtes, puis davantage, jusqu'à 10 minutes au plus. Vous pouvez la régler de 1000 à 1200000. Les hôtes que les recherches n'atteignent pas à temps n'obtiennent pas de nom DNS inverse (ils sont listés par adresse IP sauf si SNMP ou NetBIOS les nomme), et le message de statut du scan dit combien ont été manqués. Une recherche qui expire ou échoue est retentée une fois tant que la limite le permet, en interrogeant tour à tour chacun des serveurs de noms de la sonde. Augmentez-la pour un grand réseau derrière un serveur DNS lent.

`PROBE_DISCOVERY_NETBIOS_MAX_HOSTS` : pour les scans avec les noms NetBIOS activés, la recherche interroge chaque hôte sans nom système SNMP, ceux sans nom DNS inverse en premier. Laissez-la vide (ou à `0`) pour garder le plafond intégré de 2 000 ; vous pouvez la régler de 1 à 4000. Les hôtes au-delà du plafond ne sont pas interrogés, et le message de statut du scan dit combien. L'augmenter allonge aussi la recherche (sa limite de temps en dépend : environ 104 secondes pour 4 000 hôtes) et met davantage de datagrammes NBSTAT sur le réseau, ce que surveillent les règles de détection d'intrusion.

`PROBE_DISCOVERY_MAX_CONCURRENT_SCANS` : la sonde cherche un autre scan en attente chaque minute tant qu'elle a de la capacité, pour qu'un long scan ne bloque pas tous les autres. Quand toutes les places sont prises, les scans supplémentaires restent en attente jusqu'à ce qu'une place se libère. Chaque scan a sa propre concurrence d'hôtes, donc la consommation de ressources croît avec les deux réglages ; abaissez l'une ou l'autre limite pour les petits conteneurs. Réglez-la sur 1 pour exécuter les scans l'un après l'autre.

Mettez à jour le serveur OneUptime avant de mettre à jour les sondes personnalisées pour utiliser la découverte en parallèle. Le serveur doit pouvoir exclure les scans que la sonde exécute encore, afin que modifier un scan en cours mette sa nouvelle configuration en file d'attente sans risque. Si vous connectez une sonde mise à jour à un serveur plus ancien, réglez `PROBE_DISCOVERY_MAX_CONCURRENT_SCANS=1` jusqu'à la mise à jour du serveur.

### Capture de paquets

| Variable | Défaut | Ce qu'elle fait |
| --- | --- | --- |
| `PROBE_PACKET_CAPTURE_ENABLED` | désactivée | Réglez sur `true` pour permettre aux personnes qui en ont l'autorisation de lancer des captures de paquets sur cette sonde depuis le tableau de bord. Les captures ont aussi besoin du réseau de l'hôte et de la capacité `NET_RAW`. Voir [Capture de paquets](/docs/probe/packet-capture). |
| `PROBE_PACKET_CAPTURE_MAX_DURATION_IN_SECONDS` | `1800` | La plus longue capture de paquets que cette sonde exécute, de 5 à 1800. |
| `PROBE_PACKET_CAPTURE_MAX_FILE_SIZE_IN_MB` | `25` | Le plus gros fichier de capture que cette sonde produit, de 1 à 25. |

### Ce sur quoi la sonde écoute

Une sonde n'ouvre que des connexions sortantes, sauf si vous activez un écouteur, ou gardez un écouteur activé par défaut :

| Écouteur | Réglage | Défaut | En savoir plus |
| --- | --- | --- | --- |
| Requêtes entrantes et heartbeats | `PROBE_INGRESS_PORT` | Désactivé | [Ingress de requêtes entrantes](/docs/probe/incoming-request-ingress) |
| Traps SNMP | `PROBE_SNMP_TRAP_RECEIVER_ENABLED` | Activé, UDP 162 | [Surveillance des équipements réseau](/docs/monitor/network-device-monitor) |
| Syslog | `PROBE_SYSLOG_RECEIVER_ENABLED` | Activé, UDP et TCP 5140 | [Événements réseau](/docs/monitor/network-events) |
| NetFlow, IPFIX et sFlow | `PROBE_NETFLOW_RECEIVER_ENABLED` | Activé, UDP 2055, 4739 et 6343 | [Trafic réseau](/docs/monitor/network-traffic) |
| Contrôles de santé | `PORT` | Activé, TCP 3874 | `/status/live` et `/status/ready` |

Dans un conteneur, un port n'est joignable depuis d'autres machines qu'avec le réseau de l'hôte ou si vous le publiez.

Le récepteur syslog transmet au plus `PROBE_SYSLOG_RATE_LIMIT_PER_MINUTE` messages par minute, `600` par défaut. Au-delà, il transmet encore les messages d'un appareil qui en a envoyé moins d'un dixième, jusqu'à autant de nouveau, et ceux qu'il lit comme des événements réseau, jusqu'à autant de nouveau. Il rejette le reste et note dans son journal combien il en a rejeté, et quelle adresse en a envoyé le plus.

Tant que OneUptime est injoignable, y compris quand la sonde démarre avant OneUptime, la sonde garde les traps SNMP, les messages syslog et les enregistrements de flux qui arrivent, et les envoie dès que OneUptime répond, les plus anciens d'abord. Elle garde jusqu'à 2 000 traps, 5 000 messages et 15 000 enregistrements de flux, moins s'ils sont volumineux ; au-delà, elle rejette les plus anciens et note dans son journal combien. Ils ne sont que dans la mémoire de la sonde : ils sont perdus quand la sonde redémarre.

La sonde garde aussi ce que ses vérifications constatent pendant ce temps, et l'envoie avec l'heure de chaque vérification. Un résultat attend jusqu'au moment de la prochaine vérification de son moniteur, un jour au plus, et il est laissé de côté si un plus récent le suit. Au plus `PROBE_INGEST_MAX_QUEUE_SIZE` résultats attendent, eux aussi seulement dans la mémoire de la sonde.

`PROBE_NAME` et `PROBE_DESCRIPTION` ne sont lus que par les sondes qui s'enregistrent elles-mêmes avec `REGISTER_PROBE_KEY`, comme les sondes qu'une installation auto-hébergée exécute pour tous les projets. Une telle sonde définit à nouveau son nom et sa description à chaque démarrage ; on les modifie donc dans ces variables, et non dans l'Admin Dashboard. Une sonde personnalisée prend son nom et sa description dans le tableau de bord.

## Dépannage

### Diagnostiquer une sonde déconnectée

Une sonde est signalée `Disconnected` quand ses requêtes vers OneUptime cessent d'aboutir. Le journal de la sonde dit où chaque requête échouée s'est bloquée : vous avez rarement à deviner.

Dès que la sonde joint de nouveau OneUptime, vous pouvez lire la même chose sur sa page, sans shell sur son hôte. **Problèmes récents** indique de quand à quand elle n'a pas pu joindre OneUptime, combien de requêtes ont échoué, où elles se sont bloquées et comment s'est passé son autotest de connectivité, et liste les avertissements et erreurs qu'elle a journalisés. **Paramètres de démarrage** montre le bloc d'environnement qu'elle a affiché au démarrage. Les deux sont montrés aux Propriétaires du projet et aux Administrateurs du projet, pendant 24 heures ; ceux d'une sonde globale sont sous **Santé OneUptime > Sondes globales** dans l'Admin Dashboard. Tant que la sonde ne peut pas joindre OneUptime, elle ne peut rien envoyer : lisez donc son journal.

:::steps
#### Lire le bloc d'environnement affiché au démarrage

Chaque sonde affiche ses réglages au démarrage, sur une ligne qui commence par `Settings of this probe` : l'URL de OneUptime qu'elle utilise, le délai de ses requêtes, ses réglages de proxy, les résolveurs DNS dont elle a hérité, sa version et le système d'exploitation sur lequel elle tourne. Sa page les montre sous **Paramètres de démarrage**. Joignez-les chaque fois que vous signalez un problème.

#### Trouver le rapport d'échec

Chaque requête échouée vers OneUptime journalise une ligne avec `stalledAt` et ce que cela signifie. `stalledAt` est la phase que la requête n'a jamais franchie :

| `stalledAt` | Ce que cela signifie |
| --- | --- |
| `SocketAssignment` | Rien n'a quitté la machine. Le pool de sockets était saturé, ou un proxy configuré n'a jamais établi son tunnel CONNECT. |
| `TcpConnect` | La machine a envoyé SYN et n'a rien reçu en retour – un pare-feu ou un équipement de sécurité supprime des paquets, ou l'hôte est injoignable. |
| `TlsHandshake` | TCP s'est connecté, TLS n'a jamais abouti. Le plus souvent un équipement intermédiaire qui inspecte le TLS. |
| `RequestSend` | Connecté, mais la requête n'a jamais été entièrement écrite – l'autre extrémité a cessé de lire. |
| `WaitingForServerResponse` | La requête a été livrée et le serveur n'a rien renvoyé. **Le réseau de la sonde va bien** – vérifiez le serveur OneUptime, son répartiteur de charge et son proxy inverse. |
| `ResponseBody` | Le serveur a commencé à répondre et s'est arrêté en cours de route. |
| `Unknown` | La sonde n'a pas pu savoir où la requête s'est arrêtée. Lisez ensuite l'autotest de connectivité, plus bas. |

#### Lire l'autotest de connectivité

Après trois échecs consécutifs, la sonde teste le même serveur couche par couche – DNS, puis TCP, puis TLS, puis un véritable aller-retour HTTP – et journalise chaque étape avec sa durée. La première étape qui échoue est votre réponse. Quand un proxy est configuré, la sonde teste le saut vers le proxy, car c'est le seul qu'elle fait réellement. Le test s'exécute au plus une fois toutes les cinq minutes.

#### Repérer les requêtes lentes avant qu'elles échouent

Les requêtes qui aboutissent mais durent plus que `PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS` sont journalisées avec leur durée. Une sonde qui commence à journaliser des requêtes de 20 secondes est en passe de dépasser le délai de 45 secondes.
:::

Côté serveur OneUptime, une requête de sonde à laquelle il est répondu lentement – ou que la sonde a abandonnée avant qu'une réponse soit envoyée – est aussi journalisée, avec l'id de la sonde. Ces deux journaux ensemble indiquent de quel côté de la connexion se trouve le problème.

### Une sonde est en retard

Une sonde est **En retard** quand ses moniteurs attendent plus d'une minute au-delà de leur heure de vérification : ils sont alors vérifiés moins souvent que prévu. Son **Statut** dans le tableau **Sondes personnalisées** indique alors de combien elle est en retard, par exemple 15 minutes : le temps que son moniteur qui attend depuis le plus longtemps a attendu au-delà de son heure de vérification. Sa page dit la même chose, et depuis quand, sous **Vérifications des moniteurs**. Pour les sondes qu'un OneUptime auto-hébergé fait tourner lui-même, Santé OneUptime le signale aussi dans le tableau de bord admin, avec de combien et depuis quand. Il en va de même pour les équipements réseau qu'elle interroge : quand ils attendent plus d'une minute au-delà de leur heure d'interrogation, son **Statut** indique aussi **En retard**, et sa page affiche **Interrogations des équipements réseau** avec de combien et depuis quand. Un équipement qui attend son tour garde alors le statut de ses moniteurs au lieu de passer hors ligne, et les propriétaires de la sonde sont prévenus une fois : voir [Surveillance des équipements réseau](/docs/monitor/network-device-monitor#un-équipement-à-la-fois). Les administrateurs principaux sont prévenus quand une sonde globale prend du retard, et un [moniteur d'état des sondes](/docs/monitor/probe-status-monitor) peut lever une alerte quand l'une des vôtres en prend.

Une sonde peut aussi prendre du retard parce que OneUptime ne lui confie pas son travail : les réplicas App de OneUptime refusent la plupart des demandes de travail des sondes, faute de capacité, et toutes les sondes prennent du retard en même temps. Sa page le dit alors, et depuis quand, à la place de ce qu'il faut changer sur la sonde. Rien n'est à changer sur la sonde, et elle rattrape son retard dès que OneUptime distribue de nouveau le travail. Sur un OneUptime auto-hébergé, Santé OneUptime nomme ces réplicas App dans le tableau de bord admin et dit quoi faire, en commençant par les redémarrer. Les administrateurs principaux sont prévenus par leurs [Notifications de panne](/docs/emails/email-providers#être-prévenu-quand-le-mail-ou-les-sondes-sarrêtent), et chacun de ces réplicas écrit une ligne `Probe alarm:` dans son journal.

Une sonde vérifie jusqu'à `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` moniteurs à la fois, 500 avec ses réglages par défaut, et en demande d'autres dès qu'elle a de la place. Elle demande ses moniteurs au même moment de chaque minute, et quand traiter ce qui est dû déborde sur la minute suivante, elle demande plus tôt dans la minute à partir de là, si bien que ses moniteurs sont toujours vérifiés chaque minute. Elle prend du retard quand plus de moniteurs sont dus qu'elle ne peut en vérifier, par exemple quand beaucoup de leurs vérifications vont jusqu'à leur délai d'expiration. Pour qu'elle rattrape son retard :

- Mettez la sonde à jour. Une sonde plus ancienne ne demande ses moniteurs qu'une fois par minute, et vérifie donc au plus `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` moniteurs par minute.
- Laissez-la vérifier plus de moniteurs à la fois : augmentez `PROBE_MONITORING_WORKERS`, puis redémarrez la sonde. Pour les sondes qu'un OneUptime auto-hébergé fait tourner, c'est `GLOBAL_PROBE_1_MONITORING_WORKERS` dans `config.env` avec Docker Compose (`GLOBAL_PROBE_2_MONITORING_WORKERS` pour la sonde nommée par `GLOBAL_PROBE_2_NAME`), ou le `monitoringWorkers` de la sonde dans les valeurs du chart Helm.
- Donnez-lui plus de CPU et de mémoire, ou lancez une autre copie avec le même `PROBE_ID` et le même `PROBE_KEY` : les copies se partagent ses moniteurs.

Une sonde interroge jusqu'à `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` équipements réseau à la fois, 25 avec ses réglages par défaut, et en demande d'autres dès qu'elle a de la place. Elle prend du retard sur eux quand plus d'équipements sont dus qu'elle ne peut en interroger, par exemple quand beaucoup ne répondent pas et que leurs interrogations vont jusqu'à leur délai d'expiration. Pour qu'elle rattrape son retard :

- Mettez la sonde à jour. Une sonde plus ancienne ne demande ses équipements qu'une fois par minute, et en interroge donc au plus `NETWORK_DEVICE_POLL_FETCH_LIMIT` par minute, 250 par défaut.
- Laissez-la interroger plus d'équipements à la fois : augmentez `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY`, puis redémarrez la sonde. Pour les sondes qu'un OneUptime auto-hébergé fait tourner, c'est `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY` dans `config.env` avec Docker Compose (`GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY` pour la sonde nommée par `GLOBAL_PROBE_2_NAME`), ou le `networkDevicePollConcurrency` de la sonde dans les valeurs du chart Helm.
- Donnez-lui plus de CPU et de mémoire, ou lancez une autre copie avec le même `PROBE_ID` et le même `PROBE_KEY` : les copies se partagent ses équipements.
- Déplacez une partie de ses équipements vers une autre sonde.

Tant qu'elle est en retard sur ses équipements, sa page indique combien elle en interroge par minute, combien elle devrait en interroger pour interroger chacun aussi souvent que prévu, et sur quelle valeur régler `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY`, et sur combien de copies, pour suivre le rythme. La notification envoyée à ses propriétaires dit la même chose. Pour les sondes qu'un OneUptime auto-hébergé fait tourner lui-même, Santé OneUptime indique dans le tableau de bord admin ce qu'il faut régler.

### Quand une sonde perd son accès à Internet

Une sonde qui joint Internet vérifie qu'elle le joint toujours, à son démarrage puis toutes les dix minutes : elle interroge google.com, facebook.com, microsoft.com, youtube.com et apple.com en HTTPS, en passant par ses réglages de proxy. Quand elle joignait l'un d'eux et n'en joint plus aucun, elle a perdu sa sortie (un changement de pare-feu ou de proxy, un résolveur DNS en panne sur son hôte, une panne de passerelle NAT), et chaque vérification d'une adresse publique échoue avec elle. La sonde alors :

- l'écrit en une ligne dans son journal, et signale quand et pourquoi avec ses signalements : Santé OneUptime, dans l'Admin Dashboard, la nomme, et la page d'une sonde personnalisée l'indique sous **Accès à Internet** ;
- retient les résultats de ses vérifications en échec d'adresses publiques jusqu'à ce qu'elle joigne de nouveau ces sites, comme le font les sondes de OneUptime Cloud : leurs moniteurs gardent ainsi leur statut au lieu de tomber tous en même temps. Une vérification en échec interroge de nouveau les sites : la rétention commence donc dès la première. Les vérifications d'adresses privées (adresses RFC 1918, CGNAT et IPv6 locales uniques, noms à un seul label, noms se terminant par `.local` ou `.internal`, et noms qui se résolvent en de telles adresses) sont toujours signalées, de même que chaque exécution de « Tester le moniteur ». Les vérifications en échec d'un moniteur synthétique ou Custom Code sont retenues elles aussi lorsque toutes les adresses écrites dans son script sont publiques.

Définissez `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false` pour signaler chaque vérification en échec telle quelle. Une sonde qui n'a joint aucun de ces sites depuis son démarrage, comme une sonde dans un réseau isolé (air-gapped), ne retient jamais de résultat : elle signale chaque vérification comme elle l'a toujours fait.

Dans un réseau tenu à l'écart d'Internet, définissez `PROBE_INTERNET_ACCESS_CHECK_ENABLED=false`, pour que votre pare-feu ne voie aucune tentative de joindre ces sites. La sonde n'en interroge alors aucun : ni à son démarrage, ni toutes les dix minutes, ni après une vérification en échec. Elle n'essaie pas non plus les serveurs de messagerie de Google, Microsoft et Apple, comme le fait une sonde qui ne peut pas envoyer de pings quand un serveur de messagerie sur Internet ne répond pas sur le port 25. Elle signale chaque vérification en échec telle quelle, et la page d'une sonde personnalisée indique **Vérification désactivée** sous **Accès à Internet**.

Pour les sondes qu'un OneUptime auto-hébergé fait tourner, définissez `GLOBAL_PROBE_1_HOLD_RESULTS_WHEN_OFFLINE=false` dans `config.env` avec Docker Compose (`GLOBAL_PROBE_2_HOLD_RESULTS_WHEN_OFFLINE` pour la sonde nommée par `GLOBAL_PROBE_2_NAME`) et lancez `npm start`, ou définissez `probes.<name>.holdResultsWhenOffline: false` dans les valeurs du chart Helm et lancez `helm upgrade`. `GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false` et `probes.<name>.internetAccessCheckEnabled: false` désactivent cette vérification de la même façon.

Quand plusieurs sondes vérifient les mêmes moniteurs, OneUptime nomme aussi une sonde qui échoue là où les autres réussissent : plus de 80 % de ses vérifications d'au moins 10 moniteurs qu'une autre sonde a vus en ligne dans les 10 dernières minutes. Santé OneUptime l'indique, ainsi que la page d'une sonde personnalisée, sous **Autres sondes**.

### Tester depuis l'intérieur de la sonde

Une sonde peut atteindre d'autres adresses et trouver d'autres noms que votre ordinateur. Ces commandes, exécutées dans son conteneur, montrent ce que voit la sonde :

| Commande | Ce qu'elle montre |
| --- | --- |
| `ping -c 3 <address>` | Si une adresse répond à un ping. |
| `traceroute <address>` | La route vers une adresse. |
| `oneuptime lookup <name>` | Les adresses d'un nom, telles que les vérifications de la sonde les trouvent. |
| `oneuptime lookup <address>` | Le nom d'une adresse, selon chacun des serveurs DNS de la sonde. Les scans du réseau nomment les hôtes d'après lui. |
| `oneuptime in-container fetch <URL>` | Le statut HTTP avec lequel une URL répond, ou pourquoi elle ne répond pas. |
| `oneuptime in-container date` | L'horloge de la sonde. |

:::tabs
@tab Docker
```bash
docker exec oneuptime-probe oneuptime lookup fileserver.example.com
```
@tab Kubernetes
```bash
kubectl exec deploy/oneuptime-probe -- oneuptime lookup fileserver.example.com
```
:::

Les sondes d'avant la 19.1 ont `nslookup` au lieu de `oneuptime lookup`.

L'image de la sonde n'a ni shell ni autres outils. Pour utiliser les vôtres, démarrez un conteneur qui partage le réseau de la sonde :

:::tabs
@tab Docker
```bash
docker run --rm -it --network container:oneuptime-probe alpine sh
```
@tab Kubernetes
```bash
kubectl debug -it <probe-pod> --image=alpine -- sh
```
:::

### Autres problèmes

:::details La sonde s'arrête juste après avoir démarré
Son journal nomme ce qui manque : `PROBE_KEY is not set`, `Neither ONEUPTIME_URL nor PROBE_INGEST_URL is set` ou `PROBE_ID is not set`. Quand les trois sont définis mais que l'ID et la clé ne correspondent à aucune sonde, OneUptime les refuse et la sonde s'arrête aussitôt, avec la réponse de OneUptime dans son journal : `No probe has this ID and key`. Copiez de nouveau l'ID et la clé avec **Afficher l'ID et la clé**.

Quand l'ID est celui d'une sonde mais que la clé n'est pas la sienne, la page de la sonde l'indique aussi, sous son statut de connexion : quand la sonde a été refusée pour la dernière fois, et depuis quelle adresse, pendant 24 heures.
:::

:::details La sonde a démarré alors que OneUptime était injoignable
Elle continue d'essayer, et se connecte dès que OneUptime répond : 30 secondes après le premier échec, puis environ une fois par minute. Chaque échec est journalisé avec ce qui s'est mal passé et le moment où la sonde réessaie, en commençant par `Failed to register probe`. Tant qu'elle n'est pas connectée, `/status/ready` répond qu'elle n'est pas encore enregistrée.
:::

:::details La sonde est déconnectée après le redémarrage de son hôte
Elle a été lancée sans politique de redémarrage : elle est donc restée arrêtée. Démarrez-la avec `docker start oneuptime-probe`, puis donnez-lui la politique avec `docker update --restart unless-stopped oneuptime-probe`, pour qu'elle démarre d'elle-même après le prochain redémarrage.
:::

:::details La sonde fonctionnait jusqu'à ce que quelqu'un réinitialise sa clé
**Réinitialiser la clé de la sonde**, sur la page de la sonde, crée une nouvelle clé et l'ancienne cesse aussitôt de fonctionner. Copiez la nouvelle clé avec **Afficher l'ID et la clé**, définissez-la comme `PROBE_KEY` et redémarrez la sonde.

D'ici là, la page de la sonde l'indique sous son statut de connexion : quand la sonde a été refusée pour la dernière fois, depuis quelle adresse, et que la clé qu'elle envoie est celle qu'elle avait avant la réinitialisation.
:::

:::details Une sonde globale auto-hébergée apparaît deux fois, et l'ancienne reste déconnectée
Une sonde globale n'est reconnue qu'à sa clé. Lancée avec une nouvelle clé, elle s'enregistre comme une nouvelle sonde globale du même nom, et chaque moniteur reste sur l'ancienne, qui reste au statut **Déconnecté**. Cela arrive quand la clé est générée de nouveau, par exemple par le chart Helm sous Argo CD ou avec `helm template` sans `gitops: argocd`. Le journal du serveur nomme alors la nouvelle sonde et dit quoi faire. OneUptime ne déplace jamais les moniteurs de lui-même : quiconque détient `REGISTER_PROBE_KEY` peut enregistrer une sonde de n'importe quel nom, donc un nom ne prouve rien. Les nouveaux moniteurs ne reçoivent plus une sonde globale au statut **Déconnecté** depuis plus d'un jour.

Pour que les moniteurs soient de nouveau vérifiés, faites l'une de ces actions dans l'Admin Dashboard, sous **Paramètres > Sondes globales** :

- Rendez à la sonde son ancienne clé. Choisissez **Afficher l'ID et la clé** sur l'ancienne ligne, définissez cette clé comme `PROBE_KEY` de la sonde (la `key` de la sonde dans les valeurs du chart Helm, ou `GLOBAL_PROBE_1_KEY` dans `config.env`), redémarrez la sonde, puis supprimez la nouvelle ligne.
- Ou choisissez **Déplacer les moniteurs** sur l'ancienne ligne et sélectionnez la nouvelle sonde. Chaque moniteur de l'ancienne sonde, dans chaque projet, passe sur elle en une seule fois. Un moniteur qui tourne déjà sur les deux garde les deux. Supprimez ensuite l'ancienne ligne.

Fixez la clé pour qu'elle ne change plus : avec le chart Helm, définissez la `key` ou l'`existingSecret` de la sonde, ou `gitops: argocd` (voir [Argo CD et `helm template`](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#argo-cd-and-helm-template) dans la documentation du chart).
:::

:::details Un moniteur dit qu'il ne peut pas joindre une adresse privée
Les sondes refusent les adresses privées tant que vous ne les autorisez pas. Définissez `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true` sur la sonde et redémarrez-la : voir [Accès au réseau privé](/docs/self-hosted/private-network-access).
:::

Si le problème persiste, ouvrez une issue sur [GitHub](https://github.com/oneuptime/oneuptime) ou [contactez le support](https://oneuptime.com/support).

## Prochaines étapes

:::cards
- [Créer un moniteur](/docs/monitor/create-monitor): Choisir ce qui est vérifié, et par quelles sondes.
- [Ingress de requêtes entrantes](/docs/probe/incoming-request-ingress): Laisser les services sans accès à Internet envoyer leurs heartbeats par la sonde.
- [Capture de paquets](/docs/probe/packet-capture): Capturer depuis le tableau de bord le trafic que voit la sonde.
- [Accès au réseau privé](/docs/self-hosted/private-network-access): Laisser une sonde vérifier des adresses privées.
:::
