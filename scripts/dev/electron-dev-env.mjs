import path from "node:path";

export function electronDevEnvironment({ state, port, brand, env = process.env }) {
  const daemonHome = path.join(state, "daemon");
  const userDataDir = path.join(state, "profile");
  const devUrl = `http://127.0.0.1:${port}`;
  // A branded app drops FROGG_* at startup (normalizeBrandEnvironment), so
  // pass the branded names too or Electron falls back to :8081 and the
  // real profile.
  return {
    ...env,
    FROGG_HOME: daemonHome,
    [`${brand.envPrefix}_HOME`]: daemonHome,
    [`${brand.envPrefix}_LISTEN`]: "0.0.0.0:0",
    FROGG_ELECTRON_USER_DATA_DIR: userDataDir,
    [`${brand.envPrefix}_ELECTRON_USER_DATA_DIR`]: userDataDir,
    FROGG_DESKTOP_DEV_URL: devUrl,
    [`${brand.envPrefix}_DESKTOP_DEV_URL`]: devUrl,
    FROGG_LISTEN: "0.0.0.0:0",
  };
}
