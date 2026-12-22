// Rooms (MIMARI §13.1): every action is one registry command; the panel reads only when the
// core says a message arrived (`room.message` carries no text), never on a timer.

import { invoke, type CoreEvent } from "./core";
import type { Room, RoomMessage } from "./types";

export interface EventSource {
  onEvent(handler: (event: CoreEvent) => void): () => void;
}

export async function listRooms(includeClosed = false): Promise<Room[]> {
  const result = await invoke("room.list", { include_closed: includeClosed });
  return (result?.rooms ?? []) as Room[];
}

export async function showRoom(roomId: string): Promise<{ room: Room; messages: RoomMessage[] }> {
  const result = await invoke("room.show", { room_id: roomId });
  return { room: result.room as Room, messages: (result.messages ?? []) as RoomMessage[] };
}

export async function readAfter(roomId: string, after: number): Promise<{ messages: RoomMessage[]; phase: string | null }> {
  const result = await invoke("room.read", { room_id: roomId, after });
  return { messages: (result?.messages ?? []) as RoomMessage[], phase: result?.phase ?? null };
}

export async function postMessage(roomId: string, text: string): Promise<RoomMessage> {
  const result = await invoke("room.post", { room_id: roomId, text });
  return result.message as RoomMessage;
}

export async function closeRoom(roomId: string): Promise<Room> {
  const result = await invoke("room.close", { room_id: roomId });
  return result.room as Room;
}

export async function openRoom(title: string): Promise<Room> {
  const result = await invoke("room.open", { title });
  return result.room as Room;
}

/** Messages by sequence number, each once, oldest first. */
export function mergeMessages(list: RoomMessage[], incoming: RoomMessage[]): RoomMessage[] {
  const bySeq = new Map<number, RoomMessage>();
  for (const message of list) bySeq.set(message.seq, message);
  for (const message of incoming) bySeq.set(message.seq, message);
  return [...bySeq.values()].sort((a, b) => a.seq - b.seq);
}

export function lastSeq(messages: RoomMessage[]): number {
  return messages.reduce((top, message) => Math.max(top, message.seq), 0);
}

export interface RoomEventHandlers {
  /** The room the panel shows now, with the newest sequence number it holds. */
  selected(): { roomId: string; after: number } | null;
  known(roomId: string): boolean;
  onMessages(roomId: string, messages: RoomMessage[], phase: string | null): void;
  onUnread(roomId: string): void;
  /** A message for a room the list does not hold yet (a debate opened one). */
  onUnknownRoom(): void;
  onError?(cause: unknown): void;
}

/**
 * On `room.message` only that room is read, from the newest message the panel holds.
 * Other rooms are not read; they get an unread mark.
 */
export function attachRoomEvents(source: EventSource, handlers: RoomEventHandlers): () => void {
  return source.onEvent((event) => {
    if (event.kind !== "room.message") return;
    const roomId = event.data?.room_id;
    if (typeof roomId !== "string") return;
    if (!handlers.known(roomId)) {
      handlers.onUnknownRoom();
      return;
    }
    const current = handlers.selected();
    if (current && current.roomId === roomId) {
      readAfter(roomId, current.after).then(
        (result) => handlers.onMessages(roomId, result.messages, result.phase),
        (cause) => handlers.onError?.(cause),
      );
    } else handlers.onUnread(roomId);
  });
}

/** Text shown for a message: the inline text, and the file path when the full text lives in a file. */
export function messageParts(message: RoomMessage): { text: string; file: string | null } {
  return { text: message.text, file: message.file ?? null };
}
