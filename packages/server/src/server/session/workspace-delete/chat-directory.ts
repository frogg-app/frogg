import { dirname, resolve } from "node:path";

import { isChatCwd, resolveChatsRoot } from "../../agent/chat-profile.js";

/**
 * A chat's own directory, `<home>/chats/<id>/`, which holds whatever its agent wrote and is
 * deleted with it. Null for any other path, including anything deeper inside a chat, so a
 * delete can never reach above or beside the chat it belongs to.
 */
export function chatOwnDirectory(froggHome: string, cwd: string): string | null {
  const chatsRoot = resolve(resolveChatsRoot(froggHome));
  const directory = resolve(cwd);
  if (dirname(directory) !== chatsRoot || !isChatCwd(chatsRoot, directory)) return null;
  return directory;
}
