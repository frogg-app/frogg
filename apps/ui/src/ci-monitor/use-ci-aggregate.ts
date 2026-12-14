import { useMemo } from "react";
import { aggregateCiRuns, NO_CI_AGGREGATE, type CiAggregate } from "./status-aggregate";
import { useCiRuns } from "./use-ci-runs";

/**
 * The project-wide CI status for a checkout. Shares the CI pane's query (same key), so a
 * sidebar row and an open CI tab for the same checkout make one request between them.
 * An unsupported daemon, a failed request, or no runs all read as "none": the ring is an
 * ambient hint, and the CI pane is where errors are surfaced.
 */
export function useCiAggregate(input: {
  serverId: string | null | undefined;
  cwd: string | null | undefined;
  enabled: boolean;
}): CiAggregate {
  const { runs } = useCiRuns({
    serverId: input.serverId ?? "",
    cwd: input.cwd ?? "",
    enabled: input.enabled && !!input.serverId && !!input.cwd,
  });
  return useMemo(
    () => (runs.length === 0 ? NO_CI_AGGREGATE : aggregateCiRuns(runs, Date.now())),
    [runs],
  );
}
