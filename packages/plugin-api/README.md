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
others; the first one opens with the plugin. The client entry exports a renderer per view id:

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

`index.d.ts` is generated from `packages/protocol/src/plugins/api-v1.ts`; edit that file and
run `npm run generate --workspace=@frogg/plugin-api`. See the plugin docs on frogg.app.
