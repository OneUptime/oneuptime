# Secrets

A self-hosted OneUptime keeps its stored credentials encrypted with one key, `ENCRYPTION_SECRET`. Keep a copy of it with your backups: a backup restored without it reads every credential it holds as empty.

:::cards
- [ENCRYPTION_SECRET](#encryption_secret): What it protects, and where it is set.
- [How OneUptime checks it](#how-oneuptime-checks-it): A known text in the database, read at every start.
- [When it does not match](#when-encryption_secret-does-not-match-the-database): Set it back to the value the data was written with.
:::

## ENCRYPTION_SECRET

`ENCRYPTION_SECRET` encrypts every credential OneUptime stores: the server's SMTP, Twilio and email provider settings, single sign-on client secrets, monitor secrets, workflow variables, integration tokens and the private keys of the certificates OneUptime gets from Let's Encrypt. It is also the key of every password hash, and of the hash every API, probe, runner, agent and ingestion key is looked up by.

| Install | Where it is set |
| --- | --- |
| Docker Compose | `ENCRYPTION_SECRET` in `config.env`. `npm start` gives it a random value on a new install. |
| Kubernetes | `encryptionSecret` in your Helm values, or the `encryption-secret` key of the `<release>-secrets` Secret the chart makes, or `externalSecrets.encryptionSecret` for a Secret of your own. |

## How OneUptime checks it

The database keeps a known text, encrypted with `ENCRYPTION_SECRET` the first time OneUptime starts. Every start reads it, with one decryption:

- **It decrypts**: nothing to say.
- **It does not**: OneUptime does not start, so nothing is written with the wrong key. Its log says why, on one line at any `LOG_LEVEL` but `OFF`, and so do `npm run doctor` and `diagnose.sh`.

An installation that ran a release before this check has no known text yet. Its first start reads a sample of the credentials it stores instead, and writes the known text only when every one of them decrypts with `ENCRYPTION_SECRET`. When they do not, the **Health** page of the Admin Dashboard and the log say that `ENCRYPTION_SECRET` is not the key, and OneUptime starts anyway.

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

### Set ENCRYPTION_SECRET back to it

With Docker Compose, put it in `config.env` and run `npm start`. With Kubernetes, set `encryptionSecret` (or the Secret you give the chart) to it and run `helm upgrade`.
:::

Without that value, the stored credentials cannot be read back. To start OneUptime with the key it has anyway, set `ALLOW_ENCRYPTION_SECRET_MISMATCH=true`: in `config.env` with Docker Compose, or in the chart's `extraEnv` with Kubernetes:

```yaml title="values.yaml"
extraEnv:
  - name: ALLOW_ENCRYPTION_SECRET_MISMATCH
    value: "true"
```

OneUptime then starts, says on every start that the key does not match, and encrypts what it writes from then on with the key it has. Enter each stored credential again, and make new API, probe and ingestion keys. Take the setting out once `ENCRYPTION_SECRET` is right: a mix of values under two keys is harder to recover than either.
