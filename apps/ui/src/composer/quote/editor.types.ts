import type { TextSelection } from "./text";

export interface QuoteEditorKeyPressEvent {
  nativeEvent: KeyboardEvent;
  preventDefault: () => void;
}

export interface ComposerQuoteEditorProps {
  initialValue: string;
  initialSelection?: TextSelection;
  onChangeText: (text: string) => void;
  onKeyPress?: (event: QuoteEditorKeyPressEvent) => void;
  onSelectionChange?: (event: { nativeEvent: { selection: TextSelection } }) => void;
  onFocus?: () => void;
  onBlur?: () => void;
  editable?: boolean;
  accessibilityLabel?: string;
  /** Height bounds from the composer's measured height. */
  boxStyle?: { height?: number; minHeight?: number; maxHeight?: number };
  fontSize: number;
  lineHeight: number;
  color: string;
  mutedColor: string;
  /** Ranges of `text` (model offsets) to draw as links, such as resolvable `s_…`/`w_…` IDs. */
  findLinks?: (text: string) => readonly TextRange[];
  linkColor?: string;
}

export interface TextRange {
  start: number;
  end: number;
}
