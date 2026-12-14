import { configureDesktopProcess } from "./process-configuration.js";
import log from "electron-log/main";
import { handleDesktopIpc } from "./ipc-security.js";
import { withAppCsp } from "./app-csp.js";
import { registerNetworkHandlers } from "./network.js";
import {
  backgroundPairing,
  backgroundWindowIds,
  formatRedeemOutput,
  parseRedeemArgv,
  redeemExitCode,
  type BackgroundRedeemResult,
} from "./background-pairing.js";
import { hostAddInbox } from "./host-add-inbox.js";
import { pairingInbox } from "./pairing-inbox.js";
import { brand } from "@frogg/branding";

import { inheritLoginShellEnv } from "./login-shell-env.js";

import {
  buildAgentDeepLinkRoute,
  parseAgentDeepLink,
  type AgentDeepLinkTarget,
} from "@frogg/protocol/agent-deep-link";
import {
  app,
  BrowserWindow,
  autoUpdater as electronAutoUpdater,
  net,
  protocol,
  session,
  shell,
} from "electron";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { AgentNavigationInbox, parseAgentDeepLinkFromArgv } from "./agent-navigation.js";
import { registerDesktopCommands } from "./desktop-commands.js";
import { closeAllTransportSessions } from "./daemon/local-transport.js";
import { createQuitLifecycle, registerExternalQuitSignals } from "./quit-lifecycle.js";
import { runDesktopStartup } from "./desktop-startup.js";
import { installAppUpdateOnQuit } from "./features/auto-updater.js";
import { registerBrowserAutomationIpc } from "./features/browser-automation/ipc.js";
import { registerBetaAppHandlers } from "./features/beta-app/ipc.js";
import { registerDialogHandlers } from "./features/dialogs.js";
import { registerEditorTargetHandlers } from "./features/editor-targets/ipc.js";
import { setupApplicationMenu } from "./features/menu.js";
import {
  ensureNotificationCenterRegistration,
  registerNotificationHandlers,
} from "./features/notifications.js";
import { createExternalUrlOpener } from "./features/opener.js";
import { parseOpenProjectPathFromArgv } from "./open-project-routing.js";
import { getDesktopSettingsStore } from "./settings/desktop-settings-electron.js";
import { resolveDesktopWindowChromeMode } from "./window/chrome.js";
import {
  createDesktopWindowOwner,
  type DesktopWindowOwner,
  type OwnedDesktopWindow,
} from "./window/desktop-window-owner.js";
import { registerWindowManager } from "./window/window-manager.js";

import { createWindowRuntime } from "./window-runtime.js";
import { isReplyPipePath, listenForReply, sendReply } from "./redeem-reply.js";
import {
  clientStateExitCode,
  formatClientStateResult,
  parseClientStateArgv,
  type ClientStateResult,
} from "./client-state/argv.js";
import { clientStateExtraScheme, runClientStateOperation } from "./client-state/run.js";

const DEV_SERVER_URL =
  process.env.FROGG_DESKTOP_DEV_URL ?? process.env.EXPO_DEV_URL ?? "http://localhost:8081";
const APP_SCHEME = brand.scheme;
const FROGG_DEBUG = process.env.FROGG_DEBUG === "1";
const DISABLE_SINGLE_INSTANCE_LOCK = process.env.FROGG_DISABLE_SINGLE_INSTANCE_LOCK === "1";
const APP_NAME = process.env.FROGG_TEST_APP_NAME?.trim() || brand.name;
// Keep the tested Electron profile while presenting the production Frogg identity.
const PROFILE_NAME = process.env.FROGG_TEST_APP_NAME?.trim() || `${brand.name} Electron`;
const DESKTOP_WINDOW_CHROME_MODE = resolveDesktopWindowChromeMode({
  platform: process.platform,
  override: process.env.FROGG_DESKTOP_WINDOW_CONTROLS,
  isPackaged: app.isPackaged,
});
const UPDATE_QUIT_DEADLINE_MS = 5_000;
// Longer than the broker's own timeout, so a running instance's answer wins.
const REDEEM_REPLY_TIMEOUT_MS = 75_000;
// A normal launch made during a cold `--redeem` or a client state run, started again once it exits.
let relaunchAfterRedeem: string[] | null = null;
const agentNavigationInbox = new AgentNavigationInbox();

// A second-instance launch can arrive before the packaged protocol handler,
// IPC handlers, and first window exist. Wait for full bootstrap, not just
// app.whenReady(), before delivering navigation to the renderer.
let resolveBootstrapComplete: () => void;
const bootstrapComplete = new Promise<void>((resolve) => {
  resolveBootstrapComplete = resolve;
});
let bootstrapIsComplete = false;

const devWorktreeName = configureDesktopProcess(APP_NAME, PROFILE_NAME);
// `--redeem` owns stdout and stderr: its result is the only thing printed.
const redeemArgv = parseRedeemArgv(process.argv);
// `--export-client-state` / `--import-client-state` own stdout the same way.
const clientStateArgv = parseClientStateArgv(process.argv);
log.transports.console.level = redeemArgv || clientStateArgv ? false : "info";
log.initialize({ spyRendererConsole: true });

let pendingOpenProjectPath = parseOpenProjectPathFromArgv({
  argv: process.argv,
  isDefaultApp: process.defaultApp,
});
let pendingAgentNavigation = parseAgentDeepLinkFromArgv(process.argv);
// A `--redeem` link is paired in the background, never shown on screen.
if (!redeemArgv && !clientStateArgv) {
  for (const arg of process.argv) {
    if (!pairingInbox.receive(arg)) hostAddInbox.receive(arg);
  }
}

// Each window pulls its own pending open-project path on mount, keyed by
// webContents id, so deep-linked windows (second-instance launches, the
// in-app "Open in new window" action) land on the right project without
// racing a global.
let desktopWindowOwner: DesktopWindowOwner<AgentDeepLinkTarget>;

if (FROGG_DEBUG) {
  log.info("[open-project] argv:", process.argv);
  log.info("[open-project] isDefaultApp:", process.defaultApp);
  log.info("[open-project] pendingOpenProjectPath:", pendingOpenProjectPath);
}

// The renderer pulls the pending path on mount via IPC — this avoids
// a race where the push event arrives before React registers its listener.
handleDesktopIpc("frogg:get-pending-open-project", (event) => {
  const webContentsId = event.sender.id;
  const result = desktopWindowOwner.takePendingProject(webContentsId);
  log.info("[open-project] renderer requested pending path:", {
    webContentsId,
    pendingPath: result,
  });
  return result;
});

handleDesktopIpc("frogg:agent-navigation:ready", (event) => {
  return agentNavigationInbox.windowReady(event.sender.id);
});

// The installer only registers the scheme on macOS and Linux; claim it at runtime so
// `frogg://` links open the app on Windows too (dev runs pass the entry script).
if (process.defaultApp && process.argv[1]) {
  app.setAsDefaultProtocolClient(APP_SCHEME, process.execPath, [path.resolve(process.argv[1])]);
} else {
  app.setAsDefaultProtocolClient(APP_SCHEME);
}

const clientStateScheme = clientStateExtraScheme(clientStateArgv);
protocol.registerSchemesAsPrivileged(
  [APP_SCHEME, ...(clientStateScheme ? [clientStateScheme] : [])].map((scheme) => ({
    scheme,
    privileges: { standard: true, secure: true, supportFetchAPI: true },
  })),
);

// ---------------------------------------------------------------------------
// Window creation
// ---------------------------------------------------------------------------

const { createWindow, getAppDistDir, applyAppIcon } = createWindowRuntime({
  APP_NAME,
  APP_SCHEME,
  DEV_SERVER_URL,
  DESKTOP_WINDOW_CHROME_MODE,
  devWorktreeName,
  agentNavigationInbox,
});

function ownedDesktopWindow(win: BrowserWindow): OwnedDesktopWindow<AgentDeepLinkTarget> {
  return {
    webContentsId: win.webContents.id,
    isDestroyed: () => win.isDestroyed(),
    isVisible: () => win.isVisible(),
    isMinimized: () => win.isMinimized(),
    restore: () => win.restore(),
    show: () => win.show(),
    focus: () => win.focus(),
    sendAgent: (target) => win.webContents.send("frogg:event:open-agent", target),
  };
}

desktopWindowOwner = createDesktopWindowOwner<AgentDeepLinkTarget>({
  async create(input) {
    const win = await createWindow({
      initialRoute: input.initialRoute,
      restoreWindowState: input.restoreWindowState,
      onCreated: input.onCreated,
      onClosed: input.onClosed,
    });
    return ownedDesktopWindow(win);
  },
  windows: () =>
    BrowserWindow.getAllWindows()
      .filter((win) => !backgroundWindowIds.has(win.webContents.id))
      .map(ownedDesktopWindow),
  focusedWindow: () => {
    const win = BrowserWindow.getFocusedWindow();
    if (!win) return null;
    return ownedDesktopWindow(win);
  },
  agentRoute: buildAgentDeepLinkRoute,
  deliverAgent: (webContentsId, target) =>
    agentNavigationInbox.deliverOrQueue(webContentsId, target),
});

// ---------------------------------------------------------------------------
// App lifecycle
// ---------------------------------------------------------------------------

function receiveAgentDeepLink(input: string): void {
  const target = parseAgentDeepLink(input, brand.scheme) ?? parseAgentDeepLink(input, "frogg");
  if (!target) {
    return;
  }

  if (bootstrapIsComplete) {
    void desktopWindowOwner
      .openOrFocusAgent(target)
      .catch((error) => log.error("[window] failed to route agent link", error));
    return;
  }

  pendingAgentNavigation = target;
  void bootstrapComplete.then(() => {
    if (pendingAgentNavigation !== target) {
      return undefined;
    }
    pendingAgentNavigation = null;
    void desktopWindowOwner
      .openOrFocusAgent(target)
      .catch((error) => log.error("[window] failed to route queued agent link", error));
    return undefined;
  });
}

app.on("open-url", (event, url) => {
  event.preventDefault();
  if (pairingInbox.receive(url) || hostAddInbox.receive(url)) return;
  receiveAgentDeepLink(url);
});

function writeOutput(stream: NodeJS.WriteStream, text: string): Promise<void> {
  if (!text) return Promise.resolve();
  return new Promise((resolve) => {
    // A GUI process may have no usable stdio; never let that block the exit.
    setTimeout(resolve, 1_000).unref();
    try {
      stream.write(text, () => resolve());
    } catch {
      resolve();
    }
  });
}

async function finishClientState(result: ClientStateResult): Promise<void> {
  await writeOutput(process.stdout, formatClientStateResult(result));
  if (relaunchAfterRedeem) app.relaunch({ args: relaunchAfterRedeem });
  app.exit(clientStateExitCode(result));
}

async function finishRedeem(result: BackgroundRedeemResult): Promise<void> {
  const output = formatRedeemOutput(result);
  await writeOutput(process.stdout, output.stdout);
  await writeOutput(process.stderr, output.stderr);
  app.exit(redeemExitCode(result));
}

async function answerRedeemWhileBusy(additionalData: unknown): Promise<void> {
  const replyPath =
    additionalData && typeof additionalData === "object"
      ? (additionalData as { redeemReply?: unknown }).redeemReply
      : undefined;
  if (!isReplyPipePath(replyPath)) return;
  await sendReply(replyPath, {
    ok: false,
    code: "busy",
    message: `${brand.name} is moving client state between channels; try again when it is done`,
  }).catch((error) => log.error("[redeem] could not answer while busy", error));
}

/** A `--redeem` forwarded by a second instance: paired here, nothing shown or focused. */
function redeemForwardedLink(link: string, additionalData: unknown): void {
  const replyPath =
    additionalData && typeof additionalData === "object"
      ? (additionalData as { redeemReply?: unknown }).redeemReply
      : undefined;
  void bootstrapComplete
    .then(async () => {
      const pending = backgroundPairing.redeem(link);
      // macOS keeps running with every window closed: pair in one never shown.
      const helper =
        BrowserWindow.getAllWindows().length === 0
          ? await createWindow({
              hidden: true,
              onCreated: (webContentsId) => backgroundWindowIds.add(webContentsId),
            })
          : null;
      const result = await pending;
      helper?.destroy();
      return result;
    })
    .then(async (result) => {
      log.info("[redeem] forwarded link", result.ok ? "paired" : `failed: ${result.code}`);
      if (isReplyPipePath(replyPath)) await sendReply(replyPath, result);
      return undefined;
    })
    .catch((error) => log.error("[redeem] forwarded link failed", error));
}

async function setupSingleInstanceLock(): Promise<boolean> {
  if (DISABLE_SINGLE_INSTANCE_LOCK) {
    log.info("[single-instance] disabled by FROGG_DISABLE_SINGLE_INSTANCE_LOCK");
    return true;
  }

  // A second `--redeem` instance waits for the running one's answer on a pipe
  // it names in the lock's additionalData, and exits with that result.
  const reply = redeemArgv?.kind === "redeem" ? await listenForReply().catch(() => null) : null;
  const gotLock = app.requestSingleInstanceLock(reply ? { redeemReply: reply.path } : undefined);
  if (!gotLock) {
    if (clientStateArgv && clientStateArgv.kind !== "invalid") {
      await finishClientState({
        ok: false,
        operation: clientStateArgv.kind,
        code: "app_running",
        message: `${brand.name} is running; close it and try again`,
      });
      return false;
    }
    if (!redeemArgv) {
      app.quit();
      return false;
    }
    const result = (await reply?.wait(REDEEM_REPLY_TIMEOUT_MS)) ?? {
      ok: false as const,
      code: "timeout",
      message: `The running ${brand.name} did not report a pairing result`,
    };
    reply?.close();
    await finishRedeem(result);
    return false;
  }
  reply?.close();

  app.on("second-instance", (_event, commandLine, _workingDirectory, additionalData) => {
    const forwardedRedeem = parseRedeemArgv(commandLine);
    if (forwardedRedeem?.kind === "redeem" && clientStateArgv) {
      // This process never loads the app, so it cannot pair: answer at once instead of letting
      // the other instance wait out its timeout.
      void answerRedeemWhileBusy(additionalData);
      return;
    }
    if (forwardedRedeem?.kind === "redeem") {
      redeemForwardedLink(forwardedRedeem.link, additionalData);
      return;
    }
    if (forwardedRedeem) return;
    // A client state run never acts on a running app; it reports `app_running` itself.
    if (parseClientStateArgv(commandLine)) return;
    // This process is a cold `--redeem` or a client state run, and exits once done.
    if (redeemArgv || clientStateArgv) {
      relaunchAfterRedeem = commandLine.slice(1);
      return;
    }
    const pairingLink = commandLine.find((arg) => pairingInbox.receive(arg));
    if (pairingLink) {
      void bootstrapComplete.then(() => desktopWindowOwner.restoreWhenActivated());
      return;
    }
    const hostAddLink = commandLine.find((arg) => hostAddInbox.receive(arg));
    if (hostAddLink) {
      void bootstrapComplete.then(() => desktopWindowOwner.restoreWhenActivated());
      return;
    }
    const agentTarget = parseAgentDeepLinkFromArgv(commandLine);
    if (agentTarget) {
      void bootstrapComplete
        .then(() => desktopWindowOwner.openOrFocusAgent(agentTarget))
        .catch((error) => log.error("[window] failed to route second-instance agent link", error));
      return;
    }

    log.info("[open-project] second-instance commandLine:", commandLine);
    const openProjectPath = parseOpenProjectPathFromArgv({
      argv: commandLine,
      isDefaultApp: false,
    });
    log.info("[open-project] second-instance openProjectPath:", openProjectPath);
    // Relaunching the app (CLI `frogg [path]`, double-click, etc.) opens a new
    // window rather than focusing the existing one. Wait for bootstrap (not just
    // app.whenReady) so the protocol + IPC handlers exist before the window loads.
    void bootstrapComplete
      .then(() =>
        desktopWindowOwner.openAdditional({
          pendingProjectPath: openProjectPath,
        }),
      )
      .catch((error) => {
        log.error("[window] failed to create window from second-instance", error);
      });
  });

  return true;
}

async function bootstrap(): Promise<void> {
  if (redeemArgv?.kind === "invalid") {
    await finishRedeem({ ok: false, code: "usage", message: redeemArgv.message });
    return;
  }
  if (clientStateArgv?.kind === "invalid") {
    await finishClientState(await runClientStateOperation(clientStateArgv));
    return;
  }
  if (!(await setupSingleInstanceLock())) {
    return;
  }

  await app.whenReady();

  if (clientStateArgv) {
    // Nothing of the app loads: the operation reads or writes storage from a blank page.
    if (process.platform === "darwin") app.dock?.hide();
    await finishClientState(await runClientStateOperation(clientStateArgv));
    return;
  }

  const appDistDir = getAppDistDir();
  protocol.handle(APP_SCHEME, (request) => {
    const { pathname, search, hash } = new URL(request.url);
    const decodedPath = decodeURIComponent(pathname);

    // Chromium can occasionally request the exported entrypoint directly.
    // Canonicalize it back to the route URL so Expo Router sees `/`, not `/index.html`.
    if (decodedPath.endsWith("/index.html")) {
      const normalizedPath = decodedPath.slice(0, -"/index.html".length) || "/";
      return Response.redirect(`${APP_SCHEME}://app${normalizedPath}${search}${hash}`, 307);
    }

    const filePath = path.join(appDistDir, decodedPath);
    const relativePath = path.relative(appDistDir, filePath);

    if (relativePath.startsWith("..") || path.isAbsolute(relativePath)) {
      return new Response("Not found", { status: 404 });
    }

    // SPA fallback: serve index.html for routes without a file extension
    if (!relativePath || !path.extname(relativePath)) {
      return net
        .fetch(pathToFileURL(path.join(appDistDir, "index.html")).toString())
        .then(withAppCsp);
    }

    return net.fetch(pathToFileURL(filePath).toString()).then(withAppCsp);
  });

  await applyAppIcon();
  setupApplicationMenu({
    onNewWindow: () => {
      void desktopWindowOwner.openAdditional().catch((error) => {
        log.error("[window] failed to create window from menu", error);
      });
    },
  });
  ensureNotificationCenterRegistration();
  registerNetworkHandlers();
  registerDesktopCommands();
  registerWindowManager({ mode: DESKTOP_WINDOW_CHROME_MODE });
  registerDialogHandlers();
  registerNotificationHandlers();
  const openExternalUrl = createExternalUrlOpener({ open: shell.openExternal });
  handleDesktopIpc("frogg:opener:openUrl", (_event, value: unknown) => openExternalUrl(value));
  registerEditorTargetHandlers();
  registerBrowserAutomationIpc();
  registerBetaAppHandlers();

  // In-app "Open in new window": opens a window that lands on the given project
  // via the same open-project flow as a CLI launch (no move, no ownership).
  handleDesktopIpc("frogg:window:openNew", async (_event, options?: unknown) => {
    const pendingPath =
      options && typeof options === "object" && "pendingOpenProjectPath" in options
        ? (options as { pendingOpenProjectPath?: unknown }).pendingOpenProjectPath
        : null;
    await desktopWindowOwner.openAdditional({
      pendingProjectPath: typeof pendingPath === "string" ? pendingPath : null,
    });
  });

  if (redeemArgv?.kind === "redeem") {
    await redeemWithoutWindow(redeemArgv.link);
    return;
  }

  // The first window of the session restores and persists saved geometry.
  const initialAgentNavigation = pendingAgentNavigation;
  pendingAgentNavigation = null;
  await desktopWindowOwner.openPrimary({
    initialRoute: initialAgentNavigation ? buildAgentDeepLinkRoute(initialAgentNavigation) : null,
    pendingProjectPath: pendingOpenProjectPath,
  });
  pendingOpenProjectPath = null;

  // Protocol + IPC handlers and the first window now exist: release any
  // second-instance launches that arrived during cold start.
  bootstrapIsComplete = true;
  resolveBootstrapComplete();

  if (pendingAgentNavigation) {
    const target = pendingAgentNavigation;
    pendingAgentNavigation = null;
    await desktopWindowOwner.openOrFocusAgent(target);
  }

  app.on("activate", () => {
    void desktopWindowOwner.restoreWhenActivated().catch((error) => {
      console.error("Failed to restore a desktop window after activation", error);
    });
  });
}

/**
 * Cold `--redeem`: the app loads in a window that is never shown, its
 * renderer pairs, and the process exits with the result. A normal launch that
 * arrives meanwhile is relaunched once the redeem has exited.
 */
async function redeemWithoutWindow(link: string): Promise<void> {
  if (process.platform === "darwin") app.dock?.hide();
  bootstrapIsComplete = true;
  resolveBootstrapComplete();
  const pending = backgroundPairing.redeem(link);
  let result: BackgroundRedeemResult;
  try {
    await createWindow({
      hidden: true,
      onCreated: (webContentsId) => backgroundWindowIds.add(webContentsId),
    });
    result = await pending;
    // Forwarded links that arrived meanwhile are answered before exiting.
    await backgroundPairing.whenIdle();
    await session.defaultSession.flushStorageData();
  } catch (error) {
    result = {
      ok: false,
      code: "pair_failed",
      message: `Could not load ${brand.name}: ${error instanceof Error ? error.message : String(error)}`,
    };
  }
  closeAllTransportSessions();
  if (relaunchAfterRedeem) app.relaunch({ args: relaunchAfterRedeem });
  await finishRedeem(result);
}

void runDesktopStartup({
  inheritLoginShellEnv,
  bootstrapGui: bootstrap,
}).catch((error) => {
  const message = error instanceof Error ? (error.stack ?? error.message) : String(error);
  process.stderr.write(`${message}\n`);
  process.exit(1);
});

const quitLifecycle = createQuitLifecycle({
  app,
  closeTransportSessions: closeAllTransportSessions,
  installAppUpdateOnQuit: async (signal) => {
    const settings = await getDesktopSettingsStore().get();
    return installAppUpdateOnQuit({
      currentVersion: app.getVersion(),
      releaseChannel: settings.releaseChannel,
      signal,
    });
  },
  createUpdateDeadlineSignal: () => AbortSignal.timeout(UPDATE_QUIT_DEADLINE_MS),
  onUpdateError: (error) => {
    log.error("[auto-updater] failed to validate downloaded update on quit", error);
  },
});

// electron-updater forwards this event through Electron's built-in autoUpdater.
electronAutoUpdater.on("before-quit-for-update", quitLifecycle.handleBeforeQuitForUpdate);
app.on("before-quit", quitLifecycle.handleBeforeQuit);
registerExternalQuitSignals({ signals: process, quit: () => app.quit() });

app.on("window-all-closed", () => {
  // A client state run closes its storage page and exits with its own result.
  if (clientStateArgv) return;
  if (process.platform !== "darwin") {
    app.quit();
  }
});
