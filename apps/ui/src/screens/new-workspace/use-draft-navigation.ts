import { useIsFocused } from "@react-navigation/native";
import { useCallback, useEffect, useRef, useState } from "react";
import { buildNewWorkspaceDraftKey, generateDraftId } from "@/stores/draft-keys";
import { useDraftStore } from "@/stores/draft-store";
import {
  EMPTY_SUBMISSION,
  useNewWorkspaceNavigationStore,
  resolveNewWorkspaceNavigationDraft,
  type DraftSubmission,
  type NewWorkspaceNavigationDraft,
} from "@/stores/new-workspace-navigation-store";

export function useNewWorkspaceDraftNavigation(draftId: string | undefined, resumeDraft = false) {
  const key = buildNewWorkspaceDraftKey(draftId);
  const [initialDraft] = useState(() =>
    resolveNewWorkspaceNavigationDraft(
      useNewWorkspaceNavigationStore.getState().drafts[key],
      resumeDraft,
    ),
  );
  const [generation] = useState(() => initialDraft.generation || generateDraftId());
  const submission = useNewWorkspaceNavigationStore(
    (state) => state.submissions[generation] ?? EMPTY_SUBMISSION,
  );
  const isFocused = useIsFocused();
  // Creation can take many seconds; completions read this to decide whether the
  // user is still on this draft before navigating anywhere on their behalf.
  const isActiveRef = useRef(isFocused);
  useEffect(() => {
    isActiveRef.current = isFocused;
    return () => {
      isActiveRef.current = false;
    };
  }, [isFocused]);
  const isStillActive = useCallback(() => isActiveRef.current, []);
  // Leaving a draft with nothing in it dismisses it, so the sidebar only lists drafts worth
  // coming back to. One mid-submission is left to `complete`/`fail`.
  useEffect(() => {
    if (!isFocused) return;
    return () => {
      const navigation = useNewWorkspaceNavigationStore.getState();
      if (navigation.submissions[generation]?.pendingAction) return;
      const draft = navigation.drafts[key];
      if (!draft || draft.generation !== generation) return;
      // The raw record, not getDraftInput: a draft still loading from storage is not empty.
      const record = useDraftStore.getState().drafts[key];
      const input = record?.lifecycle === "active" ? record.input : undefined;
      if (!isNewWorkspaceDraftEmpty(draft, input)) return;
      navigation.forget(key, generation);
    };
  }, [isFocused, key, generation]);
  const remember = useCallback(
    (draft: Omit<NewWorkspaceNavigationDraft, "generation">) => {
      if (isFocused)
        useNewWorkspaceNavigationStore.getState().remember(key, { ...draft, generation });
    },
    [isFocused, key, generation],
  );
  const begin = useCallback(
    (action: NonNullable<DraftSubmission["pendingAction"]>) =>
      useNewWorkspaceNavigationStore.getState().begin(key, generation, action),
    [key, generation],
  );
  const fail = useCallback(
    (message: string) => {
      useNewWorkspaceNavigationStore.getState().fail(generation, message);
    },
    [generation],
  );
  const complete = useCallback(() => {
    useNewWorkspaceNavigationStore.getState().complete(key, generation);
  }, [key, generation]);
  const recordCreatedWorkspace = useCallback(
    (workspace: NonNullable<DraftSubmission["createdWorkspace"]>) => {
      useNewWorkspaceNavigationStore.getState().recordCreatedWorkspace(generation, workspace);
    },
    [generation],
  );
  return {
    initialDraft,
    isStillActive,
    remember,
    begin,
    fail,
    complete,
    recordCreatedWorkspace,
    ...submission,
  };
}

/** No prompt text, attachments or terminal command: nothing the user would lose. */
export function isNewWorkspaceDraftEmpty(
  draft: Pick<NewWorkspaceNavigationDraft, "terminalPromptText">,
  input: { text: string; attachments: readonly unknown[] } | undefined,
): boolean {
  return (
    !draft.terminalPromptText.trim() &&
    !input?.text.trim() &&
    (input?.attachments.length ?? 0) === 0
  );
}
