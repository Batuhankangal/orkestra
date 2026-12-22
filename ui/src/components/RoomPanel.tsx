import { useCallback, useEffect, useRef, useState } from "react";
import { core, errorCode } from "../core";
import { useT, type Translate } from "../i18n";
import { attachRoomEvents, closeRoom, lastSeq, listRooms, mergeMessages, messageParts, openRoom, postMessage, readAfter, showRoom } from "../rooms";
import type { Room, RoomMessage } from "../types";

export function MessageList({ t, messages }: { t: Translate; messages: RoomMessage[] }) {
  if (messages.length === 0) return <p className="card-meta">{t("room.empty")}</p>;
  return (
    <ul className="room-messages" aria-live="polite">
      {messages.map((message) => {
        const { text, file } = messageParts(message);
        return (
          <li key={message.seq} className={`room-message${message.from === "user" ? " mine" : ""}`}>
            <div className="room-message-head">
              <span className="debate-member-name">{message.from}</span>
              {message.to.length > 0 && <span className="card-meta">{t("room.to", { names: message.to.join(", ") })}</span>}
              <span className="card-meta">{message.at}</span>
            </div>
            <p className="room-text">{text}</p>
            {file && <p className="card-meta wrap mono room-file">{t("room.file", { path: file })}</p>}
          </li>
        );
      })}
    </ul>
  );
}

export default function RoomPanel({ epoch }: { epoch: number }) {
  const t = useT();
  const [rooms, setRooms] = useState<Room[]>([]);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [messages, setMessages] = useState<RoomMessage[]>([]);
  const [unread, setUnread] = useState<Set<string>>(new Set());
  const [draft, setDraft] = useState("");
  const [title, setTitle] = useState("");
  const [error, setError] = useState("");

  // The event handler reads these through refs, so it is attached once.
  const roomsRef = useRef(rooms);
  const selectedRef = useRef(selectedId);
  const messagesRef = useRef(messages);
  roomsRef.current = rooms;
  selectedRef.current = selectedId;
  messagesRef.current = messages;

  const reloadRooms = useCallback(() => {
    listRooms(true).then(setRooms, (cause) => setError(t("room.failed", { code: errorCode(cause) })));
  }, [t]);

  useEffect(() => {
    if (epoch > 0) reloadRooms();
  }, [epoch, reloadRooms]);

  useEffect(() => {
    if (!selectedId) {
      setMessages([]);
      return;
    }
    let live = true;
    showRoom(selectedId).then(
      (shown) => live && setMessages(shown.messages),
      (cause) => live && setError(t("room.failed", { code: errorCode(cause) })),
    );
    return () => {
      live = false;
    };
  }, [selectedId, t]);

  useEffect(() => {
    const client = core();
    if (!client) return;
    return attachRoomEvents(client, {
      selected: () => (selectedRef.current ? { roomId: selectedRef.current, after: lastSeq(messagesRef.current) } : null),
      known: (roomId) => roomsRef.current.some((room) => room.room_id === roomId),
      onMessages: (roomId, incoming) => {
        if (selectedRef.current === roomId) setMessages((list) => mergeMessages(list, incoming));
      },
      onUnread: (roomId) => setUnread((set) => new Set(set).add(roomId)),
      onUnknownRoom: reloadRooms,
      onError: (cause) => setError(t("room.failed", { code: errorCode(cause) })),
    });
  }, [reloadRooms, t]);

  function select(roomId: string) {
    setSelectedId(roomId);
    setUnread((set) => {
      const next = new Set(set);
      next.delete(roomId);
      return next;
    });
  }

  async function send() {
    const text = draft.trim();
    if (!selectedId || text === "") return;
    setError("");
    try {
      const message = await postMessage(selectedId, text);
      setMessages((list) => mergeMessages(list, [message]));
      setDraft("");
    } catch (cause) {
      setError(t("room.post_failed", { code: errorCode(cause) }));
    }
  }

  async function close() {
    if (!selectedId) return;
    setError("");
    try {
      await closeRoom(selectedId);
      reloadRooms();
    } catch (cause) {
      setError(t("room.failed", { code: errorCode(cause) }));
    }
  }

  async function open() {
    const name = title.trim();
    if (name === "") return;
    setError("");
    try {
      const room = await openRoom(name);
      setTitle("");
      reloadRooms();
      select(room.room_id);
    } catch (cause) {
      setError(t("room.failed", { code: errorCode(cause) }));
    }
  }

  const selected = rooms.find((room) => room.room_id === selectedId) ?? null;
  // Catch up after a reconnect: one read of the selected room, from the newest message held.
  useEffect(() => {
    if (epoch > 1 && selectedRef.current) {
      readAfter(selectedRef.current, lastSeq(messagesRef.current)).then(
        (result) => setMessages((list) => mergeMessages(list, result.messages)),
        () => undefined,
      );
    }
  }, [epoch]);

  return (
    <div className="decision-columns">
      <section className="room-list" aria-label={t("room.list_label")}>
        <ul>
          {rooms.map((room) => (
            <li key={room.room_id}>
              <button
                className={`room-pick${room.room_id === selectedId ? " selected" : ""}${room.state === "closed" ? " closed" : ""}`}
                onClick={() => select(room.room_id)}
              >
                <span className="room-title">{room.title}</span>
                <span className="card-meta">
                  {t(`room.kind.${room.kind}` as const)}
                  {room.state === "closed" ? ` · ${t("room.closed")}` : ""}
                  {unread.has(room.room_id) ? ` · ${t("room.unread")}` : ""}
                </span>
              </button>
            </li>
          ))}
        </ul>
        {rooms.length === 0 && <p className="card-meta">{t("room.none")}</p>}
        <form
          className="inline-form"
          onSubmit={(event) => {
            event.preventDefault();
            open();
          }}
        >
          <input value={title} onChange={(event) => setTitle(event.target.value)} placeholder={t("room.new_placeholder")} aria-label={t("room.new_placeholder")} />
          <button className="button" type="submit" disabled={title.trim() === ""}>{t("room.open")}</button>
        </form>
      </section>
      <section className="room-thread" aria-label={t("room.thread_label")}>
        {selected ? (
          <>
            <div className="thread-head">
              <span className="screen-title">{selected.title}</span>
              {selected.state === "open" && (
                <button className="text-button danger-text" onClick={close}>{t("room.close")}</button>
              )}
            </div>
            <p className="card-meta wrap">{t("room.members", { names: selected.members.map((member) => member.member).join(", ") })}</p>
            <MessageList t={t} messages={messages} />
            {selected.state === "open" && (
              <form
                className="inline-form"
                onSubmit={(event) => {
                  event.preventDefault();
                  send();
                }}
              >
                <input value={draft} onChange={(event) => setDraft(event.target.value)} placeholder={t("room.write")} aria-label={t("room.write")} />
                <button className="button primary" type="submit" disabled={draft.trim() === ""}>{t("room.send")}</button>
              </form>
            )}
          </>
        ) : (
          <p className="card-meta">{t("room.pick")}</p>
        )}
        {error && <p className="inline-error" role="alert">{error}</p>}
      </section>
    </div>
  );
}
