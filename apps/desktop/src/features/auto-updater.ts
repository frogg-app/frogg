import { brand } from "@frogg/branding";
import { releasesToken } from "@frogg/branding/identity";
import {
  electronUpdaterChannel,
  type GitLabUpdateFeed,
  isUpdateRateLimitError,
  resolveElectronUpdateFeed,
  UPDATE_RATE_LIMITED_MESSAGE,
} from "./app-update-config.js";
import { writeElectronUpdateConfig, resolveElectronUpdateUrl } from "./app-update-config.js";
import { existsSync } from "node:fs";
import { randomBytes } from "node:crypto";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import path from "node:path";
import { app, autoUpdater as nativeAutoUpdater, BrowserWindow } from "electron";
import { UUID } from "builder-util-runtime";
import { autoUpdater, type UpdateDownloadedEvent } from "electron-updater";
import {
  createAppUpdateService,
  type AppUpdateCheckResult,
  type AppUpdateInstallResult,
  type AppUpdateRuntime,
  type AppUpdateRuntimeConfiguration,
  type RuntimeUpdateCheckResult,
  type RuntimeUpdateInfo,
} from "./app-update-service.js";
import {
  bucketFromStagingUserId,
  rolloutManifestSchema,
  shouldAdmitAppUpdate,
  type AppReleaseChannel,
  type AppUpdateCheckIntent,
} from "./app-update-rollout.js";
import { MacUpdateInstaller } from "./mac-update/installer.js";

export {
  bucketFromStagingUserId,
  rolloutManifestSchema,
  shouldAdmitAppUpdate,
  type AppReleaseChannel,
  type AppUpdateCheckIntent,
  type AppUpdateCheckResult,
  type AppUpdateInstallResult,
};

let cachedStagingUserIdPromise: Promise<string> | null = null;

const UPDATE_CHANNEL_NOT_PUBLISHED_CODE = "ERR_UPDATER_CHANNEL_FILE_NOT_FOUND";

function isUpdateChannelNotPublished(error: unknown): boolean {
  return (
    typeof error === "object" &&
    error !== null &&
    "code" in error &&
    error.code === UPDATE_CHANNEL_NOT_PUBLISHED_CODE
  );
}

export function shouldAdmitToRollout(args: {
  channel: AppReleaseChannel;
  rolloutHours: number | undefined;
  releaseDate: string | undefined;
  now: number;
  bucket: number;
}): boolean {
  return shouldAdmitAppUpdate({ ...args, intent: "automatic" });
}

export async function resolveStagingUserId(filePath: string): Promise<string> {
  try {
    const id = (await readFile(filePath, "utf8")).trim();
    if (UUID.check(id)) {
      return id;
    }
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") {
      console.warn(`[auto-updater] Couldn't read staging user ID, creating a blank one: ${error}`);
    }
  }

  const id = UUID.v5(randomBytes(4096), UUID.OID);

  try {
    await mkdir(path.dirname(filePath), { recursive: true });
    await writeFile(filePath, id);
  } catch (error) {
    console.warn(`[auto-updater] Couldn't write out staging user ID: ${error}`);
  }

  return id;
}

export function getStagingUserId(): Promise<string> {
  if (cachedStagingUserIdPromise == null) {
    cachedStagingUserIdPromise = resolveStagingUserId(
      path.join(app.getPath("userData"), ".updaterId"),
    );
  }
  return cachedStagingUserIdPromise;
}

export function shouldInstallAppUpdateOnQuit(input: {
  platform: NodeJS.Platform;
  isAppImage: boolean;
}): boolean {
  // AppImage's no-relaunch install path blocks while launching the replacement
  // binary, which can hang after the running file has already been replaced.
  return !(input.platform === "linux" && input.isAppImage);
}

/**
 * Squirrel.Mac only installs updates signed with an Apple certificate. A brand with its own
 * updater key installs them itself; one without keeps Squirrel, for forks that sign with Apple.
 */
function createMacUpdateInstaller(): MacUpdateInstaller | null {
  const publicKey = brand.distribution.updaterPublicKey;
  if (process.platform !== "darwin" || !app.isPackaged || !publicKey) return null;
  return new MacUpdateInstaller({
    executable: app.getPath("exe"),
    stagingDirectory: path.join(app.getPath("userData"), "updater", "staged"),
    applicationId: brand.applicationId,
    name: brand.name,
    publicKey,
  });
}

class ElectronAppUpdateRuntime implements AppUpdateRuntime {
  private configured = false;
  private macInstaller: MacUpdateInstaller | null = null;
  private macPreparation: Promise<string> | null = null;
  private macStagedApp: string | null = null;
  private releaseChannel: AppReleaseChannel = "stable";

  configure(input: AppUpdateRuntimeConfiguration): void {
    this.releaseChannel = input.releaseChannel;
    const updateUrl = resolveUpdateUrl();
    if (updateUrl && !this.configured) {
      autoUpdater.updateConfigPath = writeElectronUpdateConfig(
        app.getPath("userData"),
        updateUrl,
        `${brand.id}-electron-updater`,
      );
      autoUpdater.setFeedURL({ provider: "generic", url: updateUrl });
    }
    autoUpdater.autoDownload = true;
    autoUpdater.autoRunAppAfterInstall = true;
    // Frogg revalidates the current manifest before explicitly installing on quit.
    // Electron's built-in handler would install an older download without checking
    // whether a newer release has superseded it.
    autoUpdater.autoInstallOnAppQuit = false;
    const channel = electronUpdaterChannel({
      releaseChannel: input.releaseChannel,
      gitlab: gitLabFeed(),
    });
    autoUpdater.allowPrerelease = channel === "electron-beta";
    autoUpdater.channel = channel;
    const headers = gitLabRequestHeaders();
    if (headers) autoUpdater.requestHeaders = headers;
    autoUpdater.allowDowngrade = false;
    autoUpdater.isUserWithinRollout = async (info) => {
      try {
        return await input.shouldAdmitUpdate(info as RuntimeUpdateInfo);
      } catch {
        return true;
      }
    };

    if (this.configured) return;
    this.configured = true;
    this.macInstaller = createMacUpdateInstaller();

    // electron-updater logs every emitted error before consumers can classify it.
    // Frogg reports genuine check, runtime, and install failures through the
    // callbacks below, so leave internal error logging disabled to avoid both
    // duplicate logs and expected missing-channel noise.
    const updaterLogger = autoUpdater.logger;
    autoUpdater.logger = {
      debug: updaterLogger?.debug ? (message) => updaterLogger.debug?.(message) : undefined,
      error: () => undefined,
      info: (message) => updaterLogger?.info(message),
      warn: (message) => updaterLogger?.warn(message),
    };

    autoUpdater.on("update-available", (info) => {
      input.onUpdateAvailable(info as RuntimeUpdateInfo);
    });
    autoUpdater.on("update-downloaded", (info) => {
      if (!this.macInstaller) {
        input.onUpdateDownloaded(info as RuntimeUpdateInfo);
        return;
      }
      // The update is ready only once it is verified and unpacked, so a bad signature or a
      // read-only install shows up on the update card instead of after the app has quit.
      this.prepareMacUpdate(this.macInstaller, info).then(
        () => input.onUpdateDownloaded(info as RuntimeUpdateInfo),
        (error: unknown) => input.onError(error),
      );
    });
    autoUpdater.on("download-progress", (progress) => {
      sendToAllWindows(APP_UPDATE_PROGRESS_EVENT, {
        phase: "download",
        received: progress.transferred,
        total: progress.total,
      });
    });
    autoUpdater.on("error", (error) => {
      if (isUpdateChannelNotPublished(error)) return;
      input.onError(
        isUpdateRateLimitError(error)
          ? new Error(UPDATE_RATE_LIMITED_MESSAGE, { cause: error })
          : error,
      );
    });
  }

  async checkForUpdates(): Promise<RuntimeUpdateCheckResult | null> {
    try {
      const feed = await resolveElectronUpdateFeed({
        override: process.env.FROGG_ELECTRON_UPDATE_URL,
        releaseBase: brand.distribution.releaseBase,
        releaseChannel: this.releaseChannel,
        gitlab: gitLabFeed(),
        currentVersion: app.getVersion(),
      });
      if (feed) {
        autoUpdater.updateConfigPath = writeElectronUpdateConfig(
          app.getPath("userData"),
          feed.url,
          `${brand.id}-electron-updater`,
        );
        autoUpdater.setFeedURL({ provider: "generic", url: feed.url });
        autoUpdater.channel = feed.channel;
        // electron-updater's channel setter turns allowDowngrade back on.
        autoUpdater.allowDowngrade = false;
      }
      const result = await autoUpdater.checkForUpdates();
      if (!result) return null;
      return {
        isUpdateAvailable: result.isUpdateAvailable,
        updateInfo: result.updateInfo as RuntimeUpdateInfo,
      };
    } catch (error) {
      if (isUpdateChannelNotPublished(error)) {
        throw new Error(
          "No Electron update feed has been published for this release channel yet.",
          { cause: error },
        );
      }
      if (isUpdateRateLimitError(error)) {
        throw new Error(UPDATE_RATE_LIMITED_MESSAGE, { cause: error });
      }
      throw error;
    }
  }

  async downloadUpdate(): Promise<unknown> {
    const files = await autoUpdater.downloadUpdate();
    await this.macPreparation;
    return files;
  }

  private prepareMacUpdate(
    installer: MacUpdateInstaller,
    info: UpdateDownloadedEvent,
  ): Promise<string> {
    const preparation = installer.prepare({
      version: info.version,
      archive: info.downloadedFile,
      files: info.files,
    });
    this.macPreparation = preparation;
    return preparation.then((staged) => {
      this.macStagedApp = staged;
      return staged;
    });
  }

  quitAndInstall(isSilent: boolean, isForceRunAfter: boolean): void {
    if (this.macInstaller) {
      if (!this.macStagedApp) throw new Error("The update is not ready to install.");
      this.macInstaller.install(this.macStagedApp, isForceRunAfter);
      // As electron-updater does on Windows and Linux: lets the quit lifecycle through.
      nativeAutoUpdater.emit("before-quit-for-update");
      app.quit();
      return;
    }
    autoUpdater.autoRunAppAfterInstall = isForceRunAfter;
    autoUpdater.quitAndInstall(isSilent, isForceRunAfter);
  }
}

const APP_UPDATE_AVAILABLE_EVENT = "frogg:event:app-update-available";
const APP_UPDATE_PROGRESS_EVENT = "frogg:event:app-update-progress";

function sendToAllWindows(channel: string, payload: unknown): void {
  for (const win of BrowserWindow.getAllWindows()) {
    if (!win.isDestroyed()) win.webContents.send(channel, payload);
  }
}

const appUpdateService = createAppUpdateService({
  runtime: new ElectronAppUpdateRuntime(),
  currentVersion: () => app.getVersion(),
  // The window re-checks on this, so a card that saw the update mid-download
  // enables "Download & install" as soon as the download lands.
  onUpdateStateChanged: (result) => {
    sendToAllWindows(APP_UPDATE_AVAILABLE_EVENT, {
      ...result,
      strategy: "github-release",
      checkedAt: Date.now(),
    });
  },
  isPackaged: () => app.isPackaged,
  now: () => Date.now(),
  bucket: async () => bucketFromStagingUserId(await getStagingUserId()),
  reportCheckError: (error) => {
    console.error("[auto-updater] Failed to check for updates:", error);
  },
  reportRuntimeError: (error) => {
    console.error("[auto-updater] Updater event failed:", error);
  },
  reportInstallError: (message) => {
    console.error("[auto-updater] Failed to download/install update:", message);
  },
});

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

export async function checkForAppUpdate({
  currentVersion,
  releaseChannel,
  intent,
}: {
  currentVersion: string;
  releaseChannel: AppReleaseChannel;
  intent: AppUpdateCheckIntent;
}): Promise<AppUpdateCheckResult> {
  if (getAppUpdateStrategy() === "disabled")
    return {
      hasUpdate: false,
      readyToInstall: false,
      currentVersion,
      latestVersion: currentVersion,
      body: null,
      date: null,
      errorMessage: "Electron updates are not configured for this build.",
      strategy: "disabled",
      checkedAt: Date.now(),
    };
  const result = await appUpdateService.checkForAppUpdate({
    currentVersion,
    releaseChannel,
    intent,
  });
  return { ...result, strategy: "github-release", checkedAt: Date.now() };
}

export async function downloadAndInstallUpdate(
  {
    currentVersion,
    releaseChannel,
  }: {
    currentVersion: string;
    releaseChannel: AppReleaseChannel;
  },
  onBeforeQuit?: () => Promise<void>,
): Promise<AppUpdateInstallResult> {
  if (getAppUpdateStrategy() === "disabled")
    return {
      installed: false,
      version: currentVersion,
      message: "Electron updates are not configured for this build.",
    };
  return appUpdateService.downloadAndInstallUpdate(
    { currentVersion, releaseChannel },
    onBeforeQuit,
  );
}

export async function installAppUpdateOnQuit({
  currentVersion,
  releaseChannel,
  signal,
}: {
  currentVersion: string;
  releaseChannel: AppReleaseChannel;
  signal: AbortSignal;
}): Promise<boolean> {
  if (
    getAppUpdateStrategy() === "disabled" ||
    !shouldInstallAppUpdateOnQuit({
      platform: process.platform,
      isAppImage: Boolean(process.env.APPIMAGE),
    })
  ) {
    return false;
  }

  return appUpdateService.installUpdateOnQuit({
    currentVersion,
    releaseChannel,
    signal,
  });
}

/** GitLab brands read the generic-package feed of the running build's own channel. */
function gitLabFeed(): GitLabUpdateFeed | null {
  const base = brand.distribution.updateFeedBase;
  return base ? { updateFeedBase: base, buildChannel: brand.channel } : null;
}

function resolveUpdateUrl(): string | null {
  return resolveElectronUpdateUrl(
    process.env.FROGG_ELECTRON_UPDATE_URL,
    brand.distribution.releaseBase,
    gitLabFeed(),
  );
}

/** Optional GitLab read token for a private project's update feed. */
function gitLabRequestHeaders(): Record<string, string> | null {
  if (!brand.distribution.updateFeedBase || process.env.FROGG_ELECTRON_UPDATE_URL?.trim()) {
    return null;
  }
  const token = releasesToken(brand, process.env);
  return token ? { "PRIVATE-TOKEN": token } : null;
}

export function getAppUpdateStrategy(): "disabled" | "github-release" {
  if (brand.distribution.updateMode === "disabled") return "disabled";
  return app.isPackaged &&
    (resolveUpdateUrl() || existsSync(path.join(process.resourcesPath, "app-update.yml")))
    ? "github-release"
    : "disabled";
}
