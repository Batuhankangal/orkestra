import { describe, expect, it } from "vitest";

// The room, debate, review and advisor screens are driven by core events; none of their files
// may poll. (App.tsx keeps its own older timers for the clock and card usage; they are not in this list.)
const sources = import.meta.glob("/src/**/*.{ts,tsx}", { query: "?raw", import: "default", eager: true }) as Record<string, string>;

const EVENT_DRIVEN = [
  "/src/rooms.ts", "/src/debates.ts", "/src/reviews.ts", "/src/advisors.ts",
  "/src/components/RoomPanel.tsx", "/src/components/DebatePanel.tsx", "/src/components/DebateView.tsx",
  "/src/components/ReviewPanel.tsx", "/src/components/ReviewView.tsx", "/src/components/AdvisorNotes.tsx",
  "/src/components/DecisionPage.tsx",
  "/src/local-models.ts", "/src/components/LocalModelsPage.tsx",
  "/src/media.ts", "/src/components/MediaPage.tsx",
];
const POLLING = /\bsetInterval\s*\(/;

function polling(files: string[], all: Record<string, string>): string[] {
  return files.filter((file) => POLLING.test(all[file] ?? ""));
}

describe("no polling in the decision screens", () => {
  it("every event-driven file exists and has no setInterval", () => {
    expect(EVENT_DRIVEN.filter((file) => !(file in sources))).toEqual([]);
    expect(EVENT_DRIVEN.length).toBeGreaterThan(0);
    expect(polling(EVENT_DRIVEN, sources)).toEqual([]);
  });

  it("the scan can fail: it finds the existing timer in App.tsx and a planted one", () => {
    expect(polling(["/src/App.tsx"], sources)).toEqual(["/src/App.tsx"]);
    expect(polling(["x"], { x: "const t = setInterval(load, 1000);" })).toEqual(["x"]);
  });
});
