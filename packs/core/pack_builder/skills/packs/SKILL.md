# Gents Packs (`gents::packs`)

A pack bundles collections, agents, tools, datastore tool surfaces, tasks, triggers, pages, and optional plugins for one-step install. Pack, namespace, inference slot, page, and plugin IDs must be `snake_case` (lowercase letters, digits, underscores, starting with a letter). Build and test live first (for multi-file plugins, lenses, `.tsx`/`.ts` pages, or tested views on-node, load `gents::source`), then export when packaging. Command reference: `config help pack`.

## Export a live app

1. Remove experimental documents, pages, plugins, and collections (`config help cleanup`, `db help schema collections`): everything live in the selection ships.
2. Run `pack export NAME` (selecting by ID, tag, or collection; wired `node/NAME` plugins automatically export their backing `SourceWorkspace` under the pack's namespace, or pass `options.source` / `--source NAME`). Export follows references, and exported agents become inference slots the installer binds.
3. Inspect the export receipt for anything omitted, then run `pack check` and `pack build` and fix reported findings.
4. Run `pack preview install ./DIR.pack` to verify created documents and plugin permissions. For releases or major packaging changes, test a clean install into a fresh environment when possible.

## Install and update

- Inspect with `pack search` / `pack get`, run `pack preview install` (pass `./DIR.pack` returned by `pack build`, or `./DIR` if plugin-free; never a bare `sha256:` not yet in the store or an unbuilt local coordinate) binding `options.inference_slot` (`["NAME=PROFILE_ID"]`), then finish with `pack install` passing the preview receipt's `digest` and the same `inference_slot` bindings.
- **Install ≠ wire:** installing a pack does not select its plugins as tools; wire them into each caller's `Tools` (`pack wire` or `tools update`). Own `Tools` changes take effect on your next top-level tool call (not later lines inside the same `script` call); return from the script and call the tool next without ending your reply.
- Update with `pack preview update ./DIR.pack` (a built `.pack` file, not a bare digest or unbuilt coordinate), or by editing live documents and re-exporting with a higher `version`. Never edit an installed copy in place.

## Layout

Only files listed in `manifest.json` `assets` travel with the pack: `schemas/*.graphql` (collections), `pack_config.json` (`PackConfig` keys: `agents`, `contexts`, `tools`, `datastore_tool_surfaces` [with `surface_id`], `agent_targets`, `skills`, `tasks`, `triggers`, `schedules`, `event_sources`, `pages`), `pages/<name>/page.js` (`config` + `assets`; a sibling `page.tsx`/`.ts`/`.jsx`/`.mts` and its relative imports compile to `page.js` on `pack build`, with datastore tools under each page's `data`), and `plugins/` (`plugins` + `assets`).
