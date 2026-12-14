import { describe, expect, it } from "vitest";
import {
  buildConnectionFailureCopy,
  type DirectConnectionErrorLabels,
} from "./add-host-connection-errors";

const labels: DirectConnectionErrorLabels = {
  failedToConnect: (endpoint) => `failed ${endpoint}`,
  noAdditionalDetails: (detail) => detail,
  timedOut: "timed out",
  refused: "refused",
  hostNotFound: "not found",
  hostUnreachable: "unreachable",
  tlsError: "tls",
  unableToConnect: "unable",
  passwordRequiredLocal: "open it from the app",
};

describe("buildConnectionFailureCopy password hint", () => {
  const error = new Error("Password required");

  it("points a local daemon at the app's paired open", () => {
    for (const endpoint of ["127.0.0.1:9989", "localhost:9989", "[::1]:9989"]) {
      expect(buildConnectionFailureCopy({ endpoint, error, labels }).detail).toBe(
        "open it from the app",
      );
    }
  });

  it("keeps the raw message for a remote daemon", () => {
    expect(buildConnectionFailureCopy({ endpoint: "192.168.1.5:9989", error, labels }).detail).toBe(
      "Password required",
    );
  });
});
