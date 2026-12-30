# Secrets

A self-hosted OneUptime keeps its stored credentials encrypted with one key, `ENCRYPTION_SECRET`. Keep a copy of it with your backups: a backup restored without it reads every credential it holds as empty. This page lists every secret an installation has, what it protects, what changing it breaks, and how to change it.

:::cards
- [ENCRYPTION_SECRET](#encryption_secret): What it protects, and where it is set.
- [How OneUptime checks it](#how-oneuptime-checks-it): A known text in the database, read at every start.
- [When it does not match](#when-encryption_secret-does-not-match-the-database): Set it back to the value the data was written with.
- [Rotate ENCRYPTION_SECRET](#rotate-encryption_secret): One command on Docker Compose, a Job on Kubernetes.
- [The other secrets](#the-other-secrets): The cluster key, probe and runner keys, datastore passwords, VAPID and Let's Encrypt keys.
:::

## ENCRYPTION_SECRET

`ENCRYPTION_SECRET` encrypts every credential OneUptime stores: the server's SMTP, Twilio and email provider settings, single sign-on client secrets, monitor secrets, workflow variables, integration tokens and the private keys of the certificates OneUptime gets from Let's Encrypt. It is also the key of every password hash, and of the hash every API, probe, runner, agent and ingestion key is looked up by.

| Install | Where it is set |
| --- | --- |
| Docker Compose | `ENCRYPTION_SECRET` in `config.env`. `npm start` gives it a random value on a new install. |
| Kubernetes | `encryptionSecret` in your Helm values, or the `encryption-secret` key of the `<release>-secrets` Secret the chart makes, or `externalSecrets.encryptionSecret` for a Secret of your own. |

Never change it by editing the value alone on an installation that stores credentials: every one of them then reads as empty. [Rotate it](#rotate-encryption_secret) instead.

## How OneUptime checks it

The database keeps a known text, encrypted with `ENCRYPTION_SECRET` the first time OneUptime starts. Every start reads it, with one decryption:

- **It decrypts**: nothing to say.
- **It does not**: OneUptime does not start, so nothing is written with the wrong key. Its log says why, on one line at any `LOG_LEVEL` but `OFF`, and so do `npm run doctor` and `diagnose.sh`.

An installation that ran a release before this check has no known text yet. Its first start reads a sample of the credentials it stores instead, and writes the known text only when every one of them decrypts with `ENCRYPTION_SECRET`. When they do not, the **OneUptime Health** page of the Admin Dashboard and the log say that `ENCRYPTION_SECRET` is not the key, and OneUptime starts anyway.

`npm run restore` checks a backup the same way before it changes anything, and the Enterprise Edition's restore asks you to tick a box before it restores a backup made with another `ENCRYPTION_SECRET`.

## When ENCRYPTION_SECRET does not match the database

OneUptime says:

> ENCRYPTION_SECRET is not the key this database was encrypted with: stored credentials read as empty, password sign-ins fail, and API, probe and ingestion keys do not match.

This happens when `ENCRYPTION_SECRET` changed after the data was written: a move to a new server with a new `config.env`, a backup restored onto another installation, a Helm reinstall that made a new `<release>-secrets` Secret, or a typo.

:::steps
### Find the value the data was written with

Look in your backup of `config.env`, in your secret store, or in the Secret of the release that wrote the data:

```bash
kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d
```

On the [standalone quickstart](/docs/installation/docker-compose#standalone-quickstart-no-clone-no-nodejs), look in your backup of its `.env`, if that set `ENCRYPTION_SECRET`, or in `oneuptime-secrets.tar`, [its backup](/docs/installation/docker-compose#back-up-the-quickstart) of the `server-secrets` volume, where the quickstart keeps the key. This prints it from the backup:

```bash
tar -x -O -f oneuptime-secrets.tar oneuptime-secrets/ENCRYPTION_SECRET
```

### Set ENCRYPTION_SECRET back to it

With Docker Compose, put it in `config.env` and run `npm start`. With Kubernetes, set `encryptionSecret` (or the Secret you give the chart) to it and run `helm upgrade`. When `ENCRYPTION_SECRET_FILE` names a file, OneUptime reads the key from that file instead, and only as it starts: put the value in that file, or in the secret store it comes from, then restart OneUptime (`npm start`, or `kubectl rollout restart deployment -n <namespace>`).

On the standalone quickstart, put it in `ENCRYPTION_SECRET` in the `.env` beside `compose.quickstart.yml` and run `docker compose -f compose.quickstart.yml up -d --force-recreate app ingress`: its `init-secrets` writes it into the `server-secrets` volume before OneUptime starts.
:::

Without that value, the stored credentials cannot be read back. To start OneUptime with the key it has anyway, set `ALLOW_ENCRYPTION_SECRET_MISMATCH=true`: in `config.env` with Docker Compose, or in the chart's `extraEnv` with Kubernetes:

```yaml title="values.yaml"
extraEnv:
  - name: ALLOW_ENCRYPTION_SECRET_MISMATCH
    value: "true"
```

On the standalone quickstart, set `ALLOW_ENCRYPTION_SECRET_MISMATCH=true` in the `.env` beside `compose.quickstart.yml`, then run `docker compose -f compose.quickstart.yml up -d`.

OneUptime then starts, says on every start that the key does not match, and encrypts what it writes from then on with the key it has. Enter each stored credential again, and make new API, probe and ingestion keys. Take the setting out once `ENCRYPTION_SECRET` is right: a mix of values under two keys is harder to recover than either. When the key the data was written with is lost for good, end with one deliberate step instead: make the key OneUptime has the database's. It asks you to type `adopt`, writes the database's key check with that key, so OneUptime checks it at every start again, and lists the stored values that still do not decrypt with it, by table, column and row: those are the credentials to enter again. Then take the setting out, and the **Encryption secret** finding of **OneUptime Health** clears:

:::tabs
@tab Docker Compose
From the folder OneUptime was installed in, see what it lists first, then make the key the database's:

```bash
npm run adopt-encryption-secret
npm run adopt-encryption-secret -- --apply
```

Then take `ALLOW_ENCRYPTION_SECRET_MISMATCH` out of `config.env` and run `npm start`.
@tab Kubernetes
Press **Adopt ENCRYPTION_SECRET** on that finding. On a large database its list may stop after 20 seconds: the dry run in an app pod lists every value, and changes nothing:

```bash
kubectl exec deploy/<release>-app -n <namespace> -- oneuptime adopt-encryption-secret --database-only
```

Then take `ALLOW_ENCRYPTION_SECRET_MISMATCH` out of `extraEnv` and run `helm upgrade`.
:::

On the standalone quickstart, press **Adopt ENCRYPTION_SECRET** on that finding, then take `ALLOW_ENCRYPTION_SECRET_MISMATCH` out of the `.env` beside `compose.quickstart.yml` and run `docker compose -f compose.quickstart.yml up -d`.

## Rotate ENCRYPTION_SECRET

Rotate `ENCRYPTION_SECRET` when it is still the placeholder `config.example.env` ships, or when it may have leaked. A rotation runs OneUptime with the new key as `ENCRYPTION_SECRET` and the old one as `ENCRYPTION_SECRET_PREVIOUS`, then encrypts every stored value again with the new key:

- While `ENCRYPTION_SECRET_PREVIOUS` is set, OneUptime reads what either key encrypted and writes with the new one only, so it keeps running throughout, and a pod restarted meanwhile reads everything.
- Each stored credential is decrypted with the key that wrote it and encrypted again, table by table, in small batches. The lookup hashes of probe, runner, agent, ingestion, monitor and workflow keys are made again from the keys themselves, so those keep working.
- Passwords, API keys, the master API key, SCIM bearer tokens and blocklist feed secrets are kept only as a hash of the key, never as their text, so they cannot be re-encrypted. While `ENCRYPTION_SECRET_PREVIOUS` is set, each still works, and is hashed again with the new key the first time it is used.
- Every user is signed out, because sign-in tokens are signed with `ENCRYPTION_SECRET`, and every two-factor backup code stops working: users sign in again and make new backup codes. Password reset and verification links already sent stop working too.
- Exceptions, security detections and the episodes that private incidents and alerts open are grouped by fingerprints made with `ENCRYPTION_SECRET`: those that arrive after the rotation start new groups instead of joining the ones from before. A search for an end user's session replays finds the sessions recorded before the rotation only while `ENCRYPTION_SECRET_PREVIOUS` is set. An erasure request by user erases the person's sessions from before and after the rotation, whichever of their keys it names.
- Backups made before the rotation restore only with the old key. Keep it with them.

A dry run changes nothing: it counts the rows that hold encrypted values, checks that a sample of them decrypts with the old key, and lists the API keys and SCIM tokens not hashed again yet, and how many users have not signed in since. A rotation that stops part way, for any reason, is run again the same way, and carries on: what it already re-encrypted reads with the new key and is left as it is.

:::tabs
@tab Docker Compose
:::steps
### See what a rotation does

From the folder OneUptime was installed in:

```bash
npm run rotate-encryption-secret
```

It stops, without changing anything, when `ENCRYPTION_SECRET` is not the key the database was encrypted with.

### Rotate with one command

```bash
npm run rotate-encryption-secret -- --apply
```

It asks before it starts. It then copies `config.env` beside it, gives `ENCRYPTION_SECRET` a new random value and `ENCRYPTION_SECRET_PREVIOUS` the old one, restarts OneUptime with both, and encrypts every stored value again with the new key.

When `ENCRYPTION_SECRET` is read from a file (`ENCRYPTION_SECRET_FILE`), `npm run rotate-encryption-secret -- --apply` changes nothing and prints the steps to rotate it without putting either key in `config.env`: copy the current key into a second secret file, mount it for the app, set `ENCRYPTION_SECRET_PREVIOUS_FILE` in `config.env` to its path, put a new key (`openssl rand -hex 32`) in the file `ENCRYPTION_SECRET_FILE` names, then run `npm run rotate-encryption-secret -- --apply` again. When the rotation has no API keys or SCIM tokens left to hash again, remove `ENCRYPTION_SECRET_PREVIOUS_FILE` from `config.env`, remove the old key file, and run `npm start`.

### Take the old key out of config.env

Run `npm run rotate-encryption-secret` again from time to time. Once it lists no API key or SCIM token left to hash again, or you have made new ones for those it lists, take `ENCRYPTION_SECRET_PREVIOUS` out of `config.env` and run `npm start`. A user who had not signed in by then signs in after resetting their password. Until the rotation has finished, OneUptime does not start without the old key: put it back and run the rotation again.
:::
@tab Kubernetes
:::steps
### Keep the old key in a Secret

Copy the value the release runs with into a Secret of its own. With the chart's own Secret:

```bash
kubectl create secret generic oneuptime-encryption-secret-previous -n <namespace> \
  --from-literal=encryption-secret="$(kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d)"
```

With the key in a file that `ENCRYPTION_SECRET_FILE` names (for example, mounted from a Secrets Store CSI volume), you do not need to copy the old key into a Kubernetes Secret: store the old key in a second file in the same secret store (such as `/mnt/secrets/encryption-secret-previous`) and point `encryptionSecretRotation.previousSecret.file` at it in the next step.

### Run the pods with both keys

Set the new key (`encryptionSecret`, or the Secret `externalSecrets.encryptionSecret` names), name the old one, and upgrade:

```yaml title="values.yaml"
encryptionSecret: <the new key, from openssl rand -hex 32>
encryptionSecretRotation:
  previousSecret:
    existingSecret:
      name: oneuptime-encryption-secret-previous
      passwordKey: encryption-secret
```

Wait for every pod to run the new release: a pod that still runs with only the old key writes values the rotation has to find again.

With the key in a file, which wins over `encryptionSecret`, leave `encryptionSecret` as it is: point `encryptionSecretRotation.previousSecret.file` at the mounted file holding the old key (which sets `ENCRYPTION_SECRET_PREVIOUS_FILE`, keeping the old key out of Kubernetes Secrets), upgrade, and wait for every pod to run the new release. Then put the new key in the file's secret store, and restart the pods, which read the file only as they start: `kubectl rollout restart deployment -n <namespace>`. The rotation Job mounts the same chart-wide volumes and reads both files:

```yaml title="values.yaml"
encryptionSecretRotation:
  previousSecret:
    file: /mnt/secrets/encryption-secret-previous
```

### Run the rotation Job

Upgrade once more with `encryptionSecretRotation.runJob: true`. The `<release>-rotate-encryption-secret-<revision>` Job encrypts every stored value again with the new key. Its log says what it did, and lists the API keys and SCIM tokens not hashed again yet:

```bash
kubectl logs job/<release>-rotate-encryption-secret-<revision> -n <namespace>
```

When it fails, upgrade again to run it again: it carries on.

### Take the old key out of the release

Once the Job's log, or a later run of it, lists no API key or SCIM token left to hash again, set `runJob` back to `false`, empty `encryptionSecretRotation.previousSecret`, and upgrade. Until the rotation has finished, the pods do not start without the old key.
:::
:::

## The other secrets

None of these encrypts what OneUptime stores, so each can be changed with the setting alone, at the cost given.

While `ONEUPTIME_SECRET` or `REGISTER_PROBE_KEY` is unset or still a value the OneUptime repository ships, or a datastore password still holds one, the **OneUptime Health** page of the Admin Dashboard says so, naming the setting and never its value.

### ONEUPTIME_SECRET

The cluster key OneUptime's own services present to each other. On Docker Compose, set a new value in `config.env` and run `npm start`, which recreates every container with it. On Kubernetes, set `oneuptimeSecret` (or `externalSecrets.oneuptimeSecret`) and upgrade: until every pod runs the new release, calls between an old pod and a new one are refused.

### REGISTER_PROBE_KEY

What a probe presents to register as a global probe. Probes already registered keep working. A probe you run outside the installation registers with the new value from then on: set it there too. On Docker Compose, set it in `config.env` and run `npm start`; on Kubernetes, set `registerProbeKey` (or `externalSecrets.registerProbeKey`) and upgrade.

### Probe and runner keys

The bundled global probes and Runner present `GLOBAL_PROBE_1_KEY`, `GLOBAL_PROBE_2_KEY` and `GLOBAL_RUNNER_KEY`, and register again with them at every start: set a new value in `config.env` and run `npm start`, with no gap in monitoring. A probe or Runner added to a project has a key OneUptime made: the **Reset Probe Key** button on the probe's page, or the **Reset Runner Key** button on the Runner's page, makes a new one, which you then give the probe or Runner. Rotating `ENCRYPTION_SECRET` keeps every one of these keys working.

### Datastore passwords

`DATABASE_PASSWORD` is PostgreSQL's, and PostgreSQL takes it only when it creates its database: change the password in PostgreSQL first (`ALTER USER`), then set the same value in `config.env` and run `npm start`. The ClickHouse and Valkey that Docker Compose runs take `CLICKHOUSE_PASSWORD` and `VALKEY_PASSWORD` at every start, so a new value in `config.env` and `npm start` is enough, and ClickHouse keeps its data. A datastore OneUptime does not run takes a new password where it is managed first, then in OneUptime's settings or your Helm values.

### VAPID keys

`VAPID_PUBLIC_KEY` and `VAPID_PRIVATE_KEY` (the chart's `vapid` values) sign browser push notifications. A new pair stops every browser subscribed with the old one: users turn browser notifications on again. Set both together, then run `npm start` or upgrade.

### Let's Encrypt account key

`LETS_ENCRYPT_ACCOUNT_KEY` (the chart's `letsEncrypt.accountKey`, or `letsEncrypt.existingSecret`) is the account OneUptime orders certificates for custom domains with. Left empty, OneUptime makes one and stores it encrypted with `ENCRYPTION_SECRET`. A new key is a new account: certificates already issued keep working, and renewals are ordered with the new account.
