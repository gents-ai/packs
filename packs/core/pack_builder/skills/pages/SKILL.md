# Gents Pages (`gents::pages`)

A page is a document on this node: create and edit it with `config` (`help page`) and the desktop loads it immediately (open Packs once, then sidebar; note desktop app needed in terminal). Page IDs must be `snake_case` (lowercase letters, digits, underscores, starting with a letter). No file or pack is needed. For `.tsx`/`.ts`/`.jsx`/`.mts` or multi-file pages compiled in-process on this node, load `gents::source` and use `config source` with `kind: "page"`.

## Sandbox and data

- A `Page` document stores one plain ES module (≤ 1 MiB) in a sandboxed frame: bare imports are limited to `@gents/ux-sdk`, `react`, and `react/jsx-runtime`; it cannot reach the app's DOM or Tailwind CSS. When authoring from files (`pack build`/`check`, `ux lint`, `ux preview`), `.tsx`, `.ts`, `.jsx`, and `.mts` entries plus relative imports compile in-process via `oxc` (no dynamic `import()`, cycles, or top-level `await`); direct `page create`/`update` stores `set.module` as given (plain ESM using `jsx`/`jsxs`).
- Prefer `@gents/ux-sdk` blocks over custom CSS; keep CSS layout-only or use theme tokens (`var(--...)`) when styling components — no hardcoded colors or fonts. Inspect available blocks, props, and tokens with `config help page sdk` and `config help page sdk <NAME|tokens>`.
- A page runs only the datastore tools granted in its `data` field. Read with `useQuery(ctx, surface, tool, { args, pages: 'all' })`; rows live at `data.results` and refresh automatically. Derive totals and computed values from rows rather than storing them twice.

## Theme tokens

Use theme tokens (`var(--...)`, e.g. `var(--text)`, `var(--card)`, `var(--border)`, `var(--primary)`) whenever styling components so light and dark themes both work; check `config help page sdk tokens` for the full list. Never use hex, `rgb`, `hsl`, or hardcoded colors/fonts. **Never use `--background` or `--foreground`**: they do not exist in the page frame and make text disappear.

## Completion and verification

- Handle loading, empty, error (`ErrorState` with `q.error`, `q.refresh`), and long-list states (scroll lists inside their own region), and show `LastUpdated` (`q.updatedAt`, `q.loading`).
- Run `config ["page","lint","<id>"]`, then `["ux","preview","page/<id>"]` (when this build has a renderer) proportionally to the change, fixing every reported console or data error. If preview is unavailable, say so rather than describing how it looks.
