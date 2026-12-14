import { forwardRef } from "react";
import type { EditingTextInputHandle } from "@/components/ui/text-input";
import type { ComposerQuoteEditorProps } from "./editor.types";

/** Native keeps its TextInput and shows quotes as plain `>` text; this is never mounted there. */
export const ComposerQuoteEditor = forwardRef<EditingTextInputHandle, ComposerQuoteEditorProps>(
  function ComposerQuoteEditor() {
    return null;
  },
);
