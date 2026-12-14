import { findHeadingForAnchor } from "./links";

/**
 * The rendered headings of one Preview, by slug, so an anchor can find its heading. Headings
 * sharing a slug are kept in document order, which GitHub's `slug-1`, `slug-2` anchors count by.
 */
export class HeadingRegistry<T> {
  private readonly headings = new Map<string, T[]>();

  constructor(
    /** Orders two headings; refs register in mount order, which an edit can break. */
    private readonly compare: ((left: T, right: T) => number) | null = null,
  ) {}

  /** Returns the matching unregister. */
  register(slug: string, heading: T | null): () => void {
    if (heading == null) return () => undefined;
    this.headings.set(slug, [...(this.headings.get(slug) ?? []), heading]);
    return () => {
      const remaining = (this.headings.get(slug) ?? []).filter((entry) => entry !== heading);
      if (remaining.length > 0) this.headings.set(slug, remaining);
      else this.headings.delete(slug);
    };
  }

  find(anchor: string): T | null {
    const compare = this.compare;
    if (!compare) return findHeadingForAnchor(this.headings, anchor);
    const ordered = new Map<string, T[]>();
    for (const [slug, entries] of this.headings) ordered.set(slug, [...entries].sort(compare));
    return findHeadingForAnchor(ordered, anchor);
  }
}

/** Document order for DOM nodes (web). */
export function compareDocumentOrder(left: Node, right: Node): number {
  return left.compareDocumentPosition(right) & Node.DOCUMENT_POSITION_FOLLOWING ? -1 : 1;
}
