import { describe, expect, it } from "vitest";
import {
  formatOfflineDuration,
  reconcileConnectionNotices,
  type ConnectionNotice,
  type ConnectionNoticeHostInput,
} from "./connection-notice-model";

function host(
  status: ConnectionNoticeHostInput["status"],
  statusSince = 0,
): ConnectionNoticeHostInput {
  return { serverId: "s1", label: "Home", status, statusSince };
}

function refusedHost(statusSince = 0): ConnectionNoticeHostInput {
  return { ...host("error", statusSince), pairingRequired: true };
}

describe("reconcileConnectionNotices", () => {
  it("ignores hosts that were never online", () => {
    const seenOnline = new Set<string>();
    expect(
      reconcileConnectionNotices({
        previous: [],
        hosts: [host("offline")],
        seenOnline,
        now: 5_000,
      }),
    ).toEqual([]);
  });

  it("walks offline, then reconnected, then clears", () => {
    const seenOnline = new Set<string>();
    let notices: ConnectionNotice[] = reconcileConnectionNotices({
      previous: [],
      hosts: [host("online")],
      seenOnline,
      now: 0,
    });
    expect(notices).toEqual([]);

    notices = reconcileConnectionNotices({
      previous: notices,
      hosts: [host("connecting", 1_000)],
      seenOnline,
      now: 1_000,
    });
    expect(notices).toMatchObject([{ kind: "offline", since: 1_000, showAt: 2_000 }]);

    notices = reconcileConnectionNotices({
      previous: notices,
      hosts: [host("online")],
      seenOnline,
      now: 5_000,
    });
    expect(notices).toMatchObject([{ kind: "reconnected", since: 5_000 }]);

    notices = reconcileConnectionNotices({
      previous: notices,
      hosts: [host("online")],
      seenOnline,
      now: 9_000,
    });
    expect(notices).toEqual([]);
  });

  it("does not confirm a reconnect for a blip that never became visible", () => {
    const seenOnline = new Set(["s1"]);
    const offline = reconcileConnectionNotices({
      previous: [],
      hosts: [host("connecting", 1_000)],
      seenOnline,
      now: 1_000,
    });
    expect(
      reconcileConnectionNotices({
        previous: offline,
        hosts: [host("online")],
        seenOnline,
        now: 1_400,
      }),
    ).toEqual([]);
  });
});

describe("reconcileConnectionNotices for a host that refuses this app's credential", () => {
  it("shows an unpaired notice at once for a host that was never online", () => {
    const seenOnline = new Set<string>();
    const notices = reconcileConnectionNotices({
      previous: [],
      hosts: [refusedHost(2_000)],
      seenOnline,
      now: 2_000,
    });
    expect(notices).toEqual([
      { serverId: "s1", label: "Home", kind: "unpaired", since: 2_000, showAt: 2_000 },
    ]);
    expect(seenOnline.size).toBe(0);
  });

  it("keeps the notice for as long as the host keeps refusing", () => {
    const seenOnline = new Set<string>();
    let notices = reconcileConnectionNotices({
      previous: [],
      hosts: [refusedHost(2_000)],
      seenOnline,
      now: 2_000,
    });
    notices = reconcileConnectionNotices({
      previous: notices,
      hosts: [{ ...refusedHost(2_000), label: "Renamed" }],
      seenOnline,
      now: 3_600_000,
    });
    expect(notices).toEqual([
      { serverId: "s1", label: "Renamed", kind: "unpaired", since: 2_000, showAt: 2_000 },
    ]);
  });

  it("keeps the notice through a retry that is refused again", () => {
    const seenOnline = new Set<string>();
    let notices = reconcileConnectionNotices({
      previous: [],
      hosts: [refusedHost(2_000)],
      seenOnline,
      now: 2_000,
    });
    notices = reconcileConnectionNotices({
      previous: notices,
      hosts: [host("connecting", 2_100)],
      seenOnline,
      now: 2_100,
    });
    expect(notices).toMatchObject([{ kind: "unpaired", since: 2_000 }]);
    notices = reconcileConnectionNotices({
      previous: notices,
      hosts: [refusedHost(2_200)],
      seenOnline,
      now: 2_200,
    });
    expect(notices).toMatchObject([{ kind: "unpaired", since: 2_000 }]);
  });

  it("confirms the connection once the daemon accepts it, then clears", () => {
    const seenOnline = new Set<string>();
    let notices = reconcileConnectionNotices({
      previous: [],
      hosts: [refusedHost(2_000)],
      seenOnline,
      now: 2_000,
    });
    notices = reconcileConnectionNotices({
      previous: notices,
      hosts: [host("connecting", 60_000)],
      seenOnline,
      now: 60_000,
    });
    notices = reconcileConnectionNotices({
      previous: notices,
      hosts: [host("online", 60_500)],
      seenOnline,
      now: 60_500,
    });
    expect(notices).toMatchObject([{ kind: "reconnected", since: 60_500 }]);
    notices = reconcileConnectionNotices({
      previous: notices,
      hosts: [host("online", 60_500)],
      seenOnline,
      now: 64_000,
    });
    expect(notices).toEqual([]);
  });

  it("replaces an offline notice when a host that was online starts refusing", () => {
    const seenOnline = new Set(["s1"]);
    let notices = reconcileConnectionNotices({
      previous: [],
      hosts: [host("connecting", 1_000)],
      seenOnline,
      now: 1_000,
    });
    notices = reconcileConnectionNotices({
      previous: notices,
      hosts: [refusedHost(1_500)],
      seenOnline,
      now: 1_500,
    });
    expect(notices).toMatchObject([{ kind: "unpaired", since: 1_500, showAt: 1_500 }]);
  });

  it("drops the notice when the refusal gives way to another failure on a never-online host", () => {
    const seenOnline = new Set<string>();
    const notices = reconcileConnectionNotices({
      previous: reconcileConnectionNotices({
        previous: [],
        hosts: [refusedHost(2_000)],
        seenOnline,
        now: 2_000,
      }),
      hosts: [host("error", 5_000)],
      seenOnline,
      now: 5_000,
    });
    expect(notices).toEqual([]);
  });

  it("drops the notice when the host is removed", () => {
    const seenOnline = new Set<string>();
    const notices = reconcileConnectionNotices({
      previous: reconcileConnectionNotices({
        previous: [],
        hosts: [refusedHost(2_000)],
        seenOnline,
        now: 2_000,
      }),
      hosts: [],
      seenOnline,
      now: 5_000,
    });
    expect(notices).toEqual([]);
  });
});

describe("formatOfflineDuration", () => {
  it("formats seconds and minutes", () => {
    expect(formatOfflineDuration(12_400)).toBe("12s");
    expect(formatOfflineDuration(120_000)).toBe("2m");
    expect(formatOfflineDuration(125_000)).toBe("2m 5s");
  });
});
