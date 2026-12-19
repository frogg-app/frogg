// Who each prompt the triage bridge sends is from, so Frogg shows "<author> via Discord" rather than
// the bridge's own connection. A daemon with `features.messageOnBehalfOf` stamps the sender from
// `onBehalfOf`, and only for a trusted local bridge connection like this one. A batch can mix authors,
// so it goes out as one prompt per run of same-author messages, each carrying its own author.

/** The person behind a Discord user: their id, and the name Discord shows for them. */
export const whoOf = (user) => ({
  id: String(user.id),
  name: String(user.global_name || user.username || user.id),
});

/** `onBehalfOf` for a send or create request, with the relayed `items` when there are any. */
export const onBehalfOf = (who, items = []) => ({
  source: "discord",
  externalId: who.id.slice(0, 64),
  displayName: who.name.trim().slice(0, 80) || who.id.slice(0, 80),
  ...(items.length ? { items: items.slice(0, 50) } : {}),
});

const cut = (s, n) => [...String(s)].slice(0, n).join("");

/**
 * One `onBehalfOf.items` entry (MessageRelayItemSchema) for a Discord message, so a client can draw
 * it as a Discord bubble. `kind` is post, reply or context; `images` are local image paths.
 */
export function relayItem(kind, m, { text = "", threadId, threadTitle, images = [] } = {}) {
  return {
    kind,
    id: String(m.id),
    ...(threadId ? { threadId: String(threadId) } : {}),
    ...(threadTitle ? { threadTitle: cut(threadTitle, 200) } : {}),
    channelName: "frogg-app",
    ...(m.guild_id ? { guildId: String(m.guild_id) } : {}),
    author: cut(m.author?.username ?? "", 80),
    ...(m.timestamp ? { time: cut(m.timestamp, 64) } : {}),
    text: cut(text, 8000),
    ...(images.length ? { images: images.slice(0, 20).map((f) => cut(f, 1024)) } : {}),
  };
}

/** The `onBehalfOf.items` entry for an ask answer, quoting the ask's question when it was saved. */
export function answerItem(a, { threadId, threadTitle, question } = {}) {
  return {
    kind: "answer",
    id: String(a.askId),
    ...(threadId ? { threadId: String(threadId) } : {}),
    ...(threadTitle ? { threadTitle: cut(threadTitle, 200) } : {}),
    channelName: "frogg-app",
    author: cut(a.author ?? "", 80),
    picked: cut(a.label ?? "", 200),
    ...(question ? { question: cut(question, 500) } : {}),
  };
}

/** An ask's question for answers to quote: its body's first non-empty line, without heading marks. */
export function askQuestion(body) {
  const line = String(body)
    .split("\n")
    .map((l) => l.trim().replace(/^#+/, "").trim())
    .find(Boolean);
  return cut(line ?? "", 500);
}

/**
 * Joins adjacent parts from the same person, keeping their order: [{ who, lines, images, items }].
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
      last.items.push(...(p.items ?? []));
    } else
      out.push({
        who: p.who,
        lines: [...p.lines],
        images: [...p.images],
        items: [...(p.items ?? [])],
      });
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
        ...(relay && only ? { onBehalfOf: onBehalfOf(only, runs[0].items) } : {}),
      },
    ];
  }
  return runs.map((r, i) => ({
    text: wrap(r.lines, i === 0, i === runs.length - 1),
    images: r.images,
    onBehalfOf: onBehalfOf(r.who, r.items),
  }));
}

/**
 * The card a reply posts as: the one asked for, else `needs` for a question and `done` for a closing
 * reply (action buttons included). Interim replies and `--plain` stay plain text (null).
 */
export function cardFor({ card, plain, ask, actions, done }) {
  if (card) return card;
  if (plain) return null;
  if (ask && !actions) return "needs";
  return done || actions ? "done" : null;
}
