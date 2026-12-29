# @frogg/plugin-api

TypeScript types for Frogg plugins, API v1 and v2. Types only.

```ts
import type { PluginContext } from "@frogg/plugin-api";

export default function activate(ctx: PluginContext) {
  ctx.rpc.handle("acme.example.hello", () => ({ ok: true }));
}
```

## Views

A plugin with a client half (`scope: "client"` or `"hybrid"`) and the `ui.view` capability can
draw its own pages. Each `contributes.views` entry is a tab on the plugin's page, before the
others unless [`tabs`](#tabs) says otherwise; the first one opens with the
plugin. The client entry exports a renderer per view id:

```ts
import type { ClientPluginViewRender } from "@frogg/plugin-api";

const main: ClientPluginViewRender = (root, ctx) => {
  const el = root as HTMLElement;
  el.innerHTML = `<style>
    body { background: var(--bg); color: var(--text); font-family: var(--font-body); }
    .card { background: var(--panel); border: 1px solid var(--line); border-radius: var(--r-card); }
  </style><div class="card">Hello</div><button>Copy</button>`;
  el.querySelector("button")!.onclick = () => ctx.ui.copyText?.("Hello");
  ctx.theme?.onChange(({ scheme }) => ctx.log.info(`now ${scheme}`));
};
export const views = { main };
export default function activate() {}
```

- The view has the whole width and height under the tab bar and scrolls inside itself.
- The app's theme tokens are CSS variables on the view's `:root`, with `color-scheme` and
  `data-scheme="dark|light"`, set before your code runs and updated on a theme switch. The names
  are in `apps/client/ui/styles/THEMING.md`. Give each a fallback (`var(--panel, Canvas)`) if the
  view must also work in clients without them.
- The app's web fonts don't load in the sandbox; `var(--font-body)` falls back to a system font.
- `ctx.theme`, `ctx.ui.copyText` and `ctx.view.openSettings` are optional: check before use.

## Tabs

`contributes.tabs` sets the tabs of the plugin's page in Frogg Next and their order. The first tab
opens with the plugin.

```json
"tabs": [
  { "id": "computers", "title": "Computers", "panels": ["computers"], "commands": ["acme.status"] },
  { "id": "add", "title": "Add a computer", "panels": ["add"] },
  "settings",
  "view:main",
  "overview"
]
```

- An object is a new tab with the listed `panels` and `commands`, in that order. `commands` takes
  ids from `commands` and `sessionActions`.
- A string places an existing tab: `view:<id>` for a view, or `overview`, `sessions`, `settings`,
  `permissions`, `panels` (Panels & commands), `logs` or `danger`.
- Tabs you leave out follow in the usual order. Built-in tabs can't be removed, and one that doesn't
  apply to the plugin is skipped.
- Panels and commands on no tab stay under Panels & commands, which goes away when it is empty.
- Hosts and clients from before `tabs` ignore it and show the usual tabs.

`index.d.ts` is generated from `packages/protocol/src/plugins/api-v1.ts`; edit that file and
run `npm run generate --workspace=@frogg/plugin-api`. See the plugin docs on frogg.app.
