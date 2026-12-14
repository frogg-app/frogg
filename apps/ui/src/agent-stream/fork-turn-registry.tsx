import {
  createContext,
  useContext,
  useEffect,
  useId,
  useMemo,
  useRef,
  type ReactNode,
} from "react";
import type { AssistantForkTarget } from "@/components/assistant-fork-menu";

export type ForkTurnHandler = (target: AssistantForkTarget) => Promise<void> | void;

/** DOM attribute a turn footer carries so a right-clicked message can find its turn's fork. */
export const FORK_TURN_ATTRIBUTE = "data-fork-turn";

export interface ForkTurnRegistry {
  register: (id: string, handler: ForkTurnHandler) => () => void;
  get: (id: string) => ForkTurnHandler | undefined;
}

const ForkTurnRegistryContext = createContext<ForkTurnRegistry | null>(null);

export function createForkTurnRegistry(): ForkTurnRegistry {
  const handlers = new Map<string, ForkTurnHandler>();
  return {
    register(id, handler) {
      handlers.set(id, handler);
      return () => {
        if (handlers.get(id) === handler) handlers.delete(id);
      };
    },
    get: (id) => handlers.get(id),
  };
}

export function ForkTurnRegistryProvider({
  registry,
  children,
}: {
  registry: ForkTurnRegistry;
  children: ReactNode;
}) {
  return (
    <ForkTurnRegistryContext.Provider value={registry}>{children}</ForkTurnRegistryContext.Provider>
  );
}

/**
 * Publishes a turn footer's fork action for the timeline context menu. Returns the `dataSet` to
 * put on the footer so the menu can match a message to the footer that follows it, or undefined
 * when there is no fork or no menu listening.
 */
export function useRegisterForkTurn(
  handler: ForkTurnHandler | undefined,
): { forkTurn: string } | undefined {
  const registry = useContext(ForkTurnRegistryContext);
  const id = useId();
  const handlerRef = useRef(handler);
  handlerRef.current = handler;
  const hasHandler = Boolean(handler);

  useEffect(() => {
    if (!registry || !hasHandler) return;
    return registry.register(id, (target) => handlerRef.current?.(target));
  }, [hasHandler, id, registry]);

  return useMemo(
    () => (registry && hasHandler ? { forkTurn: id } : undefined),
    [hasHandler, id, registry],
  );
}

/** The fork action of the first turn footer at or after `message` in document order. */
export function findForkTurnForMessage(
  root: Element,
  message: Element,
  registry: ForkTurnRegistry,
): ForkTurnHandler | null {
  for (const footer of root.querySelectorAll(`[${FORK_TURN_ATTRIBUTE}]`)) {
    if (!(message.compareDocumentPosition(footer) & Node.DOCUMENT_POSITION_FOLLOWING)) continue;
    const handler = registry.get(footer.getAttribute(FORK_TURN_ATTRIBUTE) ?? "");
    if (handler) return handler;
    return null;
  }
  return null;
}
