import { Command } from "commander";
import { withOutput } from "../../output/index.js";
import { addJsonAndDaemonHostOptions } from "../../utils/command-options.js";
import { runUploadsAuditCommand } from "./audit.js";
import { runUploadsRebuildCommand } from "./rebuild.js";
import { runUploadsReleaseDeviceCommand } from "./release-device.js";

export function createUploadsCommand(): Command {
  const uploads = new Command("uploads").description(
    "Review and release files held by unsent drafts",
  );

  addJsonAndDaemonHostOptions(
    uploads
      .command("audit")
      .description("List each device's draft uploads and when it was last seen"),
  ).action(withOutput(runUploadsAuditCommand));

  addJsonAndDaemonHostOptions(
    uploads
      .command("release-device")
      .description("Delete the files a device's unsent drafts hold")
      .argument("<device>", "Device key, from `uploads audit`")
      .option("--yes", "Delete them; without it, only say what would go"),
  ).action(withOutput(runUploadsReleaseDeviceCommand));

  addJsonAndDaemonHostOptions(
    uploads
      .command("rebuild")
      .description(
        "Rebuild the upload record from every conversation on the host; delete files nothing uses",
      )
      .option("--yes", "Apply it; without it, only show what would happen")
      .option(
        "--accept-unaudited",
        "Delete unused files even though some agents' conversations could not be searched",
      ),
  ).action(withOutput(runUploadsRebuildCommand));

  return uploads;
}
