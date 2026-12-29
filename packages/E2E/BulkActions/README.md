# Bulk Actions fixture

An offline harness for the bulk actions the table audit built on the shared
bulk switch (`Common/UI/Components/BulkUpdate/BulkSwitchActions.tsx`), and for
the Admin Dashboard's Enterprise Licenses list. It bundles the production pages
with esbuild, replaces only the `ModelAPI` / `API` data boundary and the
synthetic user's permissions, and serves them on `127.0.0.1:4458`. No Docker,
no database, no sign-in.

The pages:

- the Workflows list (`Pages/Workflow/Workflows.tsx`, the default), and one
  workflow's own page (`?page=workflow`, under `/workflows/<id>`), both with
  workflows that are failing at `?failing=1` (#14848);
- the Monitors list (`?page=monitors`), whose Enable and Disable write Disable
  Monitoring the other way round;
- a status page's Email Subscribers (`?page=subscribers`), whose only bulk
  change is Unsubscribe;
- Admin Dashboard > Enterprise Licenses (`?page=licenses`, under `/admin/`),
  reached through the Admin Dashboard's Enterprise plugin, as its own build
  reaches it;
- one license's own page (`?page=license`, under
  `/admin/settings/enterprise-licenses/<id>`), for its Customer Access card and
  Customer Activity (#13779).

`BulkActions.spec.ts` drives the shared switch the way a person does:

- an action offered only when it would change something (Enable for rows that
  are off, Disable for rows that are on);
- the question that counts only the rows that will change, names them, and
  says what the change does to them (`BulkSwitchConsequences.ts`); Cancel sends
  nothing;
- one update per row, of the switch only, and a result that says how many
  changed, which were left alone and why ("Already disabled."), and which the
  server refused, in its words (`?refuse=<ids>`);
- a member who may not change the list (`?role=viewer`): the actions locked,
  with the missing permission on hover, and nothing sent;
- Unsubscribe on the subscriber list, and never a way to subscribe people
  again;
- a phone's width (390 pixels), dark mode (`?theme=dark`) and German
  (`?lang=de`).

`EnterpriseLicenses.spec.ts` drives the license list: Delete in each row's ⋯
menu and in Bulk Actions, both naming each license by its company and masked
key and saying what deleting one does to the installations that use its key;
and the bulk Change Expiry Date, which asks for a day after today, writes it to
each license, leaves one already expiring that day alone, and lists one the
server refuses; and Export CSV, whose file reads like the list, every key
masked. At 1280 and 390 pixels, light and dark, and in German. On a license's
own page, it checks who at the customer is told, the activity they were sent
and did, newest first, and that Send License Email and Revoke Page Links each
say what they do, ask first, send nothing on Cancel and report the result;
light and dark.

A switch's question counts only the rows it changes, and says how many of the
selection are in that state already ("1 selected workflow is already
disabled."), so the count under the question and the count in the bar add up.

`BulkRuns.spec.ts` watches runs that go through the shared bulk runner and its
progress dialog while they go on (`?hold=1` keeps every create and two-factor
post waiting until the spec lets it through with
`window.__fixture.releaseAll()`):

- Admin Dashboard > Users (`?page=users`, under `/admin/`): Require and Do Not
  Require Two Factor Auth, four users at once, each a post to
  `/user/<id>/set-two-factor-auth-required`; Add to Project, one user at a
  time, each a team membership in the project and team picked; Stop, and a
  user the server refuses (`?refuse=<user id>`);
- a status page's Email Subscribers: Add in Bulk, four addresses at once, a
  line that is not an address skipped with why, an address the server
  refuses (`?refuse=<address>`), and a paste with no address in it refused
  under its field, with nothing sent;
- the results in the actions' own words ("6 Users updated", "2 Users
  added", "6 Subscribers added");
- at 1280 and 390 pixels, dark, German, and Persian read right to left
  (`?lang=fa`), its progress percent in Persian digits.

`FailingWorkflows.spec.ts` looks at a workflow whose runs fail (`?failing=1`): a
red "Failing" beside "Enabled" in the list and on its own page, there with since
when and the way to its runs, and nothing of it on one that was turned off. At
1280 and 390 pixels, light and dark, in German and in Persian.

The fixture records every create on `window.__fixture.creates`, every
two-factor post on `window.__fixture.posts`, and the most of each in flight at
once on `window.__fixture.highWater`.

The Enterprise Licenses screen ships in the Enterprise Edition. The server
resolves the Admin Dashboard's plugin as its build does
(`Common/UI/esbuild-enterprise.js`), says which edition it bundled at
`/edition.json`, and the license specs skip where ee/ is not checked out - as
in the Dashboard Offline UI job, which removes it. `ONEUPTIME_EDITION=community`
builds the Community Edition with ee/ present.

`Fixture/Fixture.js` records every update the page sends on
`window.__fixture.updates` and every delete on `window.__fixture.deletes`, so
the assertions check what was written as well as what the page drew.

## Run it

```
cd packages/E2E
npm install
npm run test-bulk-actions-ui
```

Screenshots land in `output/playwright/bulk-actions-ui/`, named
`*-synthetic.png` because every record in them is fabricated.

## Poke at it by hand

```
cd packages/E2E
node BulkActions/Fixture/server.js
```

Then open
`http://127.0.0.1:4458/dashboard/10000000-0000-4000-8000-000000000001/workflows`,
`http://127.0.0.1:4458/admin/settings/enterprise-licenses?page=licenses`, or a
license's own page,
`http://127.0.0.1:4458/admin/settings/enterprise-licenses/6c1f0e2d-3b4a-4c5d-8e6f-7a8b9c0d1e04?page=license`.
