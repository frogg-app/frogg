// Who each prompt the triage bridge sends is from, so Frogg shows "<author> via Discord" rather than
// the bridge's own connection. A daemon with `features.messageOnBehalfOf` stamps the sender from
// `onBehalfOf`, and only for a trusted local bridge connection like this one. A batch can mix authors,
// so it goes out as one prompt per run of same-author messages, each carrying its own author.

/** The person behind a Discord user: their id, and the name Discord shows for them. */
export const whoOf = (user) => ({
  id: String(user.id),
  name: String(user.global_name || user.username || user.id),
});

/** `onBehalfOf` for a send or create request. */
export const onBehalfOf = (who) => ({
  source: "discord",
  externalId: who.id.slice(0, 64),
  displayName: who.name.trim().slice(0, 80) || who.id.slice(0, 80),
});

/**
 * Joins adjacent parts from the same person, keeping their order: [{ who, lines, images }].
 * Parts with no lines are dropped.
 */
export function mergeParts(parts) {
  const out = [];
  for (const p of parts) {
    if (!p.lines.length) continue;
    const last = out.at(-1);
    if (last && last.who.id === p.who.id) {
      last.lines.push(...p.lines);
      last.images.push(...p.images);
    } else out.push({ who: p.who, lines: [...p.lines], images: [...p.images] });
  }
  return out;
}

/**
 * The prompts for one delivery: `head` before the messages and `foot` after, as one prompt when the
 * daemon can't stamp authors (`relay` false) or only one person wrote; otherwise one prompt per
 * author run, the head on the first and the foot on the last. Each is { text, images, onBehalfOf? }.
 */
export function prompts(parts, { head, foot, relay }) {
  const runs = mergeParts(parts);
  const wrap = (lines, first, last) =>
    [...(first ? [head, ""] : []), ...lines, ...(last ? ["", foot] : [])].join("\n");
  if (!relay || runs.length <= 1) {
    const only = runs.length === 1 ? runs[0].who : null;
    return [
      {
        text: wrap(
          runs.flatMap((r) => r.lines),
          true,
          true,
        ),
        images: runs.flatMap((r) => r.images),
        ...(relay && only ? { onBehalfOf: onBehalfOf(only) } : {}),
      },
    ];
  }
  return runs.map((r, i) => ({
    text: wrap(r.lines, i === 0, i === runs.length - 1),
    images: r.images,
    onBehalfOf: onBehalfOf(r.who),
  }));
}
