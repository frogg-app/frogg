// Electron is the production desktop shell.
const path = require("node:path");
const { loadBrand } = require("../../scripts/dev/branding/load.cjs");

function createConfig(brand) {
  const productName = brand.name;
  const account = process.env.TRUSTED_SIGNING_ACCOUNT;
  let azureSignOptions;
  if (account) {
    const endpoint = process.env.TRUSTED_SIGNING_ENDPOINT;
    const profile = process.env.TRUSTED_SIGNING_PROFILE;
    if (!endpoint || !profile)
      throw new Error("Trusted Signing requires endpoint and certificate profile.");
    azureSignOptions = {
      endpoint,
      codeSigningAccountName: account,
      certificateProfileName: profile,
      publisherName: brand.publisher,
    };
  }
  const artifactName = `${brand.artifactPrefix}-\${version}-\${os}-\${arch}.\${ext}`;
  const icons = path.resolve(__dirname, "../../.generated/branding/icons");
  const windowsInstaller = path.resolve(__dirname, "../../.generated/branding/windows-installer");
  // package.json carries no brand metadata: description, homepage and author
  // flow into the .deb, AppImage and Windows file properties, so they come
  // from the brand here.
  const email = brand.publisherEmail ?? null;
  const website = brand.links?.website ?? null;
  const extraMetadata = {
    description: brand.description,
    author: email ? { name: brand.publisher, email } : { name: brand.publisher },
    ...(website ? { homepage: website } : {}),
  };
  return {
    appId: brand.applicationId,
    productName,
    executableName: brand.id,
    artifactName,
    extraMetadata,
    copyright: `Copyright © ${new Date().getFullYear()} ${brand.publisher}`,
    npmRebuild: false,
    asar: true,
    directories: { output: "release" },
    files: [
      "dist/**/*",
      "!**/*.map",
      "!**/*.test.*",
      "!dist/daemon/!(local-transport|transport-endpoint|ssh-password).*",
      "!dist/integrations/cli-install/**/*",
      "!dist/daemon/cli/**/*",
    ],
    extraResources: [
      { from: "../ui/dist", to: "app-dist" },
      { from: "../../.generated/branding/brand.json", to: "brand.json" },
      // Only the PNG. getWindowIconCandidates prefers resources/icon.ico on
      // Windows, but an Electron window icon built from our multi-size ICO
      // renders as the generic app icon in the taskbar and window thumbnail;
      // the PNG is what upstream ships and what actually works. The ICO is
      // still stamped into the executable itself by electron-builder, which
      // is what Explorer and the installer use.
      { from: path.join(icons, "icon.png"), to: "icon.png" },
    ],
    protocols: [{ name: brand.name, schemes: [brand.scheme] }],
    publish: null,
    mac: {
      category: "public.app-category.developer-tools",
      icon: path.join(icons, "icon.icns"),
      target: ["dmg", "zip"],
      hardenedRuntime: true,
      notarize: false,
      extendInfo: {
        NSMicrophoneUsageDescription: "Use your microphone for voice conversations.",
      },
    },
    linux: {
      category: "Development",
      icon: path.join(icons, "icon.png"),
      target: ["AppImage", "deb", "tar.gz"],
      maintainer: email ? `${brand.publisher} <${email}>` : brand.publisher,
    },
    win: {
      icon: path.join(icons, "icon.ico"),
      target: ["nsis", "zip"],
      ...(azureSignOptions ? { azureSignOptions } : {}),
    },
    // One-click per-user installer; brand:prepare generates the UI include and artwork.
    // The include also migrates older per-machine installs (see windows-installer.nsh).
    nsis: {
      oneClick: true,
      perMachine: false,
      runAfterFinish: true,
      deleteAppDataOnUninstall: false,
      include: path.join(windowsInstaller, "installer.nsh"),
      installerIcon: path.join(icons, "icon.ico"),
      uninstallerIcon: path.join(icons, "icon.ico"),
      shortcutName: productName,
      uninstallDisplayName: productName,
    },
  };
}
module.exports = createConfig(loadBrand());
