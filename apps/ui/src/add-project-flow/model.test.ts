import { describe, expect, it } from "vitest";
import {
  brandProjectDirectory,
  backAddProjectPage,
  chooseAddProjectHost,
  currentAddProjectPage,
  moveAddProjectActiveIndex,
  moveAddProjectSelection,
  openAddProjectFlow,
  browseAddProjectDirectory,
  openDirectoryBrowserPage,
  setAddProjectActiveIndex,
  setAddProjectPageInput,
  setNewFolderName,
  shouldFallBackToHomeDirectory,
  type AddProjectHost,
} from "./model";
import {
  addProjectMethodEmptyText,
  buildAddProjectMethods,
  buildManualGithubRepositoryChoices,
  invalidFolderNameReason,
} from "./options";

const HOST: AddProjectHost = {
  serverId: "host-1",
  label: "Local",
  canAddProject: true,
  canBrowse: true,
  canCloneGithubRepositories: true,
  canSearchGithubRepositories: true,
  canCreateFolder: true,
};

describe("Add Project navigation", () => {
  it("falls back to home only for an untouched brand directory that fails to list", () => {
    const brandDirectory = "/srv/projects";
    expect(
      shouldFallBackToHomeDirectory({
        listingFailed: true,
        browsedDirectory: brandDirectory,
        brandDirectory,
      }),
    ).toBe(true);
    // The user navigated away: their failure, their retry.
    expect(
      shouldFallBackToHomeDirectory({
        listingFailed: true,
        browsedDirectory: "/srv/projects/web",
        brandDirectory,
      }),
    ).toBe(false);
    expect(
      shouldFallBackToHomeDirectory({
        listingFailed: false,
        browsedDirectory: brandDirectory,
        brandDirectory,
      }),
    ).toBe(false);
    // A brand that names no directory already starts at home.
    expect(
      shouldFallBackToHomeDirectory({
        listingFailed: true,
        browsedDirectory: "~",
        brandDirectory: "~",
      }),
    ).toBe(false);
  });

  it("starts every directory browsing session at the brand's directory", () => {
    // "~" unless the brand names one; the daemon resolves either.
    const directory = brandProjectDirectory();
    let state = openAddProjectFlow({ hosts: [HOST] });
    state = openDirectoryBrowserPage(state, HOST.serverId);
    expect(currentAddProjectPage(state)).toMatchObject({
      directory,
      query: "",
    });
    state = setAddProjectPageInput(state, "/tmp");
    state = backAddProjectPage(state)!;
    state = openDirectoryBrowserPage(state, HOST.serverId);
    expect(currentAddProjectPage(state)).toMatchObject({
      directory,
      query: "",
    });
  });

  it("skips a single connected host without adding it to history", () => {
    const state = openAddProjectFlow({ hosts: [HOST] });

    expect(currentAddProjectPage(state)).toEqual({
      kind: "method",
      hostId: "host-1",
      activeIndex: 0,
      error: null,
      isSubmitting: false,
    });
    expect(backAddProjectPage(state)).toBeNull();
  });

  it("restores page input and selection after Back", () => {
    const secondHost = { ...HOST, serverId: "host-2", label: "Remote" };
    let state = openAddProjectFlow({ hosts: [HOST, secondHost] });
    state = setAddProjectPageInput(state, "rem");
    state = setAddProjectActiveIndex(state, 1);
    state = chooseAddProjectHost(state, secondHost.serverId);
    state = openDirectoryBrowserPage(state, secondHost.serverId);

    state = backAddProjectPage(state) ?? state;
    state = backAddProjectPage(state) ?? state;

    expect(currentAddProjectPage(state)).toEqual({
      kind: "host",
      query: "rem",
      activeIndex: 1,
      error: null,
    });
  });

  it("wraps keyboard selection in both directions", () => {
    expect(moveAddProjectActiveIndex(2, 3, "next")).toBe(0);
    expect(moveAddProjectActiveIndex(0, 3, "previous")).toBe(2);
    expect(moveAddProjectSelection(0, [true, false, true], "next")).toBe(2);
  });

  it("browses to a directory, clearing the filter and the New folder row", () => {
    let state = openAddProjectFlow({ hosts: [HOST] });
    state = openDirectoryBrowserPage(state, HOST.serverId);
    expect(currentAddProjectPage(state)).toMatchObject({
      activeIndex: -1,
      newFolderName: null,
    });
    state = setAddProjectPageInput(state, "src");
    state = setNewFolderName(state, "game");
    state = browseAddProjectDirectory(state, "/home/dev/src");
    expect(currentAddProjectPage(state)).toMatchObject({
      kind: "directory-browser",
      directory: "/home/dev/src",
      query: "",
      activeIndex: -1,
      newFolderName: null,
    });
  });

  it("opens a clone destination browser where the last clone went", () => {
    const repository = {
      id: "repo-1",
      nameWithOwner: "frogg-app/frogg",
      cloneUrl: "git@github.com:frogg-app/frogg.git",
      description: null,
      updatedAt: null,
    };
    let state = openAddProjectFlow({ hosts: [HOST] });
    state = openDirectoryBrowserPage(state, HOST.serverId, { kind: "clone", repository }, "~/dev");
    expect(currentAddProjectPage(state)).toMatchObject({
      kind: "directory-browser",
      directory: "~/dev",
      purpose: { kind: "clone", repository },
    });
  });
});

describe("Add Project options", () => {
  it("hides every mutating method when the host lacks stable project identity", () => {
    const outdatedHost = { ...HOST, canAddProject: false };

    expect(buildAddProjectMethods(outdatedHost)).toEqual([]);
    expect(addProjectMethodEmptyText(outdatedHost)).toBe("Update the host to use Add Project.");
  });

  it("keeps host-upgrade methods discoverable while hiding local-only Browse", () => {
    expect(
      buildAddProjectMethods({
        ...HOST,
        canBrowse: false,
        canCloneGithubRepositories: false,
        canSearchGithubRepositories: false,
        canCreateFolder: false,
      }),
    ).toEqual([
      {
        id: "local-directory",
        label: "Local directory",
        description: "Browse to a directory on Local",
      },
      {
        id: "github",
        label: "Clone repository",
        description: "Update this host to clone GitHub repositories",
        disabled: true,
      },
    ]);
  });

  it("rejects folder names that are empty or leave the directory", () => {
    expect(invalidFolderNameReason("game")).toBeNull();
    for (const name of ["", "  ", ".", "..", "a/b", "a\\b"]) {
      expect(invalidFolderNameReason(name)).not.toBeNull();
    }
  });

  it("offers manual URL and protocol-specific owner/repo clone choices", () => {
    expect(buildManualGithubRepositoryChoices("git@github.com:frogg-app/frogg.git")).toEqual([
      expect.objectContaining({
        id: "manual:git@github.com:frogg-app/frogg.git",
        nameWithOwner: "frogg-app/frogg",
        cloneUrl: "git@github.com:frogg-app/frogg.git",
      }),
    ]);
    expect(buildManualGithubRepositoryChoices("frogg-app/frogg")).toEqual([
      expect.objectContaining({
        cloneProtocol: "https",
        cloneUrl: "frogg-app/frogg",
      }),
      expect.objectContaining({
        cloneProtocol: "ssh",
        cloneUrl: "frogg-app/frogg",
      }),
    ]);
    expect(buildManualGithubRepositoryChoices("frogg")).toEqual([]);
  });
});
