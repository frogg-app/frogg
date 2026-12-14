import { i18n } from "@/localisation/i18next";
import {
  isCompleteGitRemote,
  parseGitHubRemoteUrl,
  parseGitRemoteLocation,
} from "@frogg/protocol/git-remote";
import type { AddProjectHost, GithubRepositoryChoice } from "./model";

export type AddProjectMethodId = "local-directory" | "browse" | "github" | "import";

export interface AddProjectMethodOption {
  id: AddProjectMethodId;
  label: string;
  description: string;
  disabled?: boolean;
}

export function filterAddProjectHosts(hosts: AddProjectHost[], query: string): AddProjectHost[] {
  const normalized = query.trim().toLowerCase();
  if (!normalized) return hosts;
  return hosts.filter(
    (host) =>
      host.label.toLowerCase().includes(normalized) ||
      host.serverId.toLowerCase().includes(normalized),
  );
}

export function buildAddProjectMethods(host: AddProjectHost): AddProjectMethodOption[] {
  if (!host.canAddProject) return [];
  const options: AddProjectMethodOption[] = [];
  options.push({
    id: "local-directory",
    label: i18n.t("addProject.methods.localDirectory.label"),
    description: i18n.t("addProject.methods.localDirectory.description", {
      host: host.label,
    }),
  });
  if (host.canBrowse) {
    options.push({
      id: "browse",
      label: i18n.t("addProject.methods.systemPicker.label"),
      description: i18n.t("addProject.methods.systemPicker.description"),
    });
  }
  options.push({
    id: "github",
    label: i18n.t("addProject.methods.clone.label"),
    description: githubMethodDescription(host),
    disabled: !host.canCloneGithubRepositories,
  });
  if (host.canImportProject)
    options.push({
      id: "import",
      label: i18n.t("projectImport.title"),
      description: i18n.t("projectImport.description"),
    });
  return options;
}

export function addProjectMethodEmptyText(host: AddProjectHost | null): string {
  return host?.canAddProject === false
    ? "Update the host to use Add Project."
    : "No matching options";
}

function githubMethodDescription(host: AddProjectHost): string {
  if (!host.canCloneGithubRepositories) {
    return i18n.t("addProject.methods.clone.updateHost");
  }
  if (host.canSearchGithubRepositories) {
    return i18n.t("addProject.methods.clone.description");
  }
  return i18n.t("addProject.methods.clone.manualDescription");
}

export function pathBaseName(path: string): string {
  const trimmed = path.replace(/[\\/]+$/, "");
  const parts = trimmed.split(/[\\/]/);
  return parts[parts.length - 1] ?? trimmed;
}

export function buildManualGithubRepositoryChoices(query: string): GithubRepositoryChoice[] {
  const repo = query.trim();
  if (!repo) return [];

  if (isCompleteGitRemote(repo)) {
    const identity = parseGitHubRemoteUrl(repo);
    const location = parseGitRemoteLocation(repo);
    const remoteName = location ? pathBaseName(location.path).replace(/\.git$/u, "") : repo;
    return [
      {
        id: `manual:${repo}`,
        nameWithOwner: identity?.repo ?? remoteName,
        cloneUrl: repo,
        description: "Clone this repository URL",
        updatedAt: null,
      },
    ];
  }

  const shorthand = repo.match(/^([^\s/]+)\/([^\s/]+)$/u);
  if (!shorthand) return [];
  const nameWithOwner = `${shorthand[1]}/${shorthand[2]}`;
  return (["https", "ssh"] as const).map((cloneProtocol) => ({
    id: `manual:${cloneProtocol}:${nameWithOwner}`,
    nameWithOwner,
    cloneUrl: nameWithOwner,
    cloneProtocol,
    description: `Clone owner/repo via ${cloneProtocol.toUpperCase()}`,
    updatedAt: null,
  }));
}

export function parentDirectory(path: string): string | null {
  const normalized = path.replace(/\\/g, "/");
  const trimmed = normalized.replace(/\/+$/, "");
  if (!trimmed || /^[A-Za-z]:$/.test(trimmed)) return null;
  if (/^\/\/[^/]+\/[^/]+$/.test(trimmed)) return null;
  const index = trimmed.lastIndexOf("/");
  if (index < 0) return null;
  if (index === 0) return "/";
  if (index === 2 && /^[A-Za-z]:/.test(trimmed)) return `${trimmed.slice(0, 2)}/`;
  return trimmed.slice(0, index);
}

export function joinDirectoryPath(parent: string, name: string): string {
  const trimmedParent = parent.replace(/[\\/]+$/, "");
  const separator = trimmedParent.includes("\\") && !trimmedParent.includes("/") ? "\\" : "/";
  return `${trimmedParent}${separator}${name}`;
}

/** Returns why `name` cannot be a new folder name, or null when it can. */
export function invalidFolderNameReason(name: string): string | null {
  const trimmed = name.trim();
  if (!trimmed || trimmed === "." || trimmed === ".." || /[\\/]/.test(trimmed)) {
    return i18n.t("directoryBrowser.newFolderInvalid");
  }
  return null;
}
