import type { Request, Response } from "express";
import { describe, expect, test } from "vitest";

import { createClaimOfferStore } from "./claim-offer-store.js";
import {
  createFrontDeviceAccessHandler,
  type DeviceAccessDependencies,
} from "./device-access-routes.js";

/**
 * `offer_live`: the Rust front renders `/code/:code` itself and asks the worker,
 * which holds the claim-offer store, whether its own offer is still live.
 */
describe("front device-access offer_live op", () => {
  function ask(offers: ReturnType<typeof createClaimOfferStore>, token: unknown): unknown {
    const handler = createFrontDeviceAccessHandler({
      offers,
    } as unknown as DeviceAccessDependencies);
    let sent: unknown;
    const res = { json: (body: unknown) => (sent = body), status: () => res };
    handler({ body: { op: "offer_live", token } } as Request, res as unknown as Response, () => {});
    return sent;
  }

  test("reports a live token without consuming it", () => {
    const offers = createClaimOfferStore();
    const { token } = offers.issue();
    expect(ask(offers, token)).toEqual({
      outcome: "ok",
      result: { live: true },
    });
    expect(ask(offers, token)).toEqual({
      outcome: "ok",
      result: { live: true },
    });
    expect(offers.consume(token)).toBe(true);
    expect(ask(offers, token)).toEqual({
      outcome: "ok",
      result: { live: false },
    });
  });

  test("an unknown or missing token is not live", () => {
    const offers = createClaimOfferStore();
    expect(ask(offers, "nope")).toEqual({
      outcome: "ok",
      result: { live: false },
    });
    expect(ask(offers, undefined)).toEqual({
      outcome: "ok",
      result: { live: false },
    });
  });
});
