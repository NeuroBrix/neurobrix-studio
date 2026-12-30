/**
 * The history Studio sends to `/v1/chat/completions`, and the engine's compaction adopted.
 *
 * The engine owns compaction: when a history would pass its session's ceiling it folds the oldest
 * messages into the model's own summary, answers, and says so in the reply (`compaction`). The
 * announcement carries the HEAD it built, ready to send (`messages`), and how many of the
 * request's leading non-system messages that head stands for (`replaces`). Studio composes
 * nothing: it marks the last message the head stands for, and from then on sends the head
 * verbatim in place of everything up to that mark, so the engine does not fold the same messages
 * again. The whole conversation stays on screen and on disk.
 */
import type { Attachment, Compaction, StoredMessage } from "./studio.js";

export interface ChatPayload {
  messages: { role: string; content: string; attachments?: Attachment[] }[];
  /** For each non-system message sent, the index in the history it stands for (a head's messages: its mark). */
  origins: number[];
}

/**
 * The messages to send for `history`: the instructions, then the last compaction's head, then what follows it.
 * When `allowedAttachments` is provided, attachment blocks whose kind is not accepted by the active model
 * are stripped so switching to a text-only model never breaks the conversation with HTTP 400.
 */
export function chatPayload(
  instructions: string | undefined,
  history: StoredMessage[],
  allowedAttachments?: readonly Attachment["kind"][],
): ChatPayload {
  const messages: ChatPayload["messages"] = [];
  const origins: number[] = [];
  if (instructions) {
    messages.push({ role: "system", content: instructions });
  }
  let mark = -1;
  for (let i = history.length - 1; i >= 0; i--) {
    if (history[i].compaction) {
      mark = i;
      break;
    }
  }
  for (const m of mark >= 0 ? (history[mark].compaction?.messages ?? []) : []) {
    messages.push({ role: m.role, content: m.content });
    origins.push(mark);
  }
  for (let i = mark + 1; i < history.length; i++) {
    const { role, content, attachments } = history[i];
    const filteredAttachments =
      allowedAttachments === undefined
        ? attachments
        : attachments?.filter((att) => allowedAttachments.includes(att.kind));
    messages.push({
      role,
      content,
      ...(filteredAttachments?.length ? { attachments: filteredAttachments } : {}),
    });
    origins.push(i);
  }
  return { messages, origins };
}

/**
 * `history` with the compaction the engine announced for the request `sent`: the last message its
 * head stands for carries it. Refused by name when the announcement does not fit what was sent.
 */
export function adoptCompaction(
  history: StoredMessage[],
  sent: ChatPayload,
  c: Compaction,
): StoredMessage[] {
  const m = c.replaces;
  const total = sent.origins.length;
  const fits = Number.isInteger(m) && m >= 1 && m <= total && c.messages.length >= 1;
  const mark = fits ? sent.origins[m - 1] : -1;
  if (mark < 0 || (m < total && sent.origins[m] === mark)) {
    throw new Error(
      `The engine says its summary replaces ${m} of the ${total} message(s) Studio sent, which does not end on a ` +
        "message of this conversation; Studio cannot resend it.",
    );
  }
  return history.map((msg, i) => (i === mark ? { ...msg, compaction: c } : msg));
}
