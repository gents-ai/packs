# ivercbot_review pack

The `ivercbot_review` pack connects an installed local ivercbot to the Gents desktop. It installs one local presence collection, a narrow datastore surface and an optional **Review** page.

## Installed content

- `ReviewerPresence`, one record per `(presence_id, node_did)` with the active flag, heartbeat time and pack version.
- The `ivercbot_review` datastore surface, with `get_presence` and the keyed `set_presence` upsert.
- A **Review** page that shows the selected local node's presence and refreshes it while enabled.

## Install

Install the published pack into an initialized Gents home:

```sh
gents config pack install gents/ivercbot_review --home ~/.gents
```

From a checkout of this repository, install the local directory instead:

```sh
gents config pack install ./packs/experimental/ivercbot_review --home ~/.gents
```

The page document is enabled when installed, while the plugin itself starts off. Turn **Review** on under UX Plugins in the desktop. While it is on, the page upserts one `ReviewerPresence` record for the selected local node and refreshes its heartbeat every 30 seconds. Turning it off or closing Gents stops the refresh; a heartbeat older than 120 seconds is treated as off.

## Local reviewer

An installed ivercbot connects to the pack through `ivercbot gents-watch`, which its `install-agent` command schedules as `com.iverc.ivercbot-gents` every minute. The watcher verifies that the loopback endpoint in `<gents.home>/runtime.json` is serving the same local node, requires a fresh active `ReviewerPresence` row for that node, and then runs one normal review pass.

The presence record is only a trigger. The watcher still honors ivercbot's reviewer pause, run lock, repository allowlist, budgets, verification and posting policy. A missing runtime, stale heartbeat, stopped reviewer or active run leaves it idle. `ivercbot gents-watch --status` prints the presence check without starting a pass.

## Access and provenance

The pack installs no access-control policies. Apply node and collection policies as needed for the local environment; the page's field and tool declarations are grants to the page, not access-control policy. `ReviewerPresence` is an advisory local record, never authorization for repository access or publication.

## Validation

```sh
gents config pack check ./packs/experimental/ivercbot_review
GENTS=<path-to-gents> make test-ivercbot_review
```
