import { describe, expect, it } from "vitest";
import { notifyPlan, pushToast, toastOf, type Toast } from "./notify";

describe("terminal.notify handling", () => {
  it("the setting off shows nothing at all, even with a hidden window and permission", () => {
    expect(notifyPlan({ enabled: false, windowHidden: true, permission: "granted" })).toEqual({ toast: false, system: false });
  });

  it("the setting on: always a toast; the system notice only when the window is hidden and permission is granted", () => {
    expect(notifyPlan({ enabled: true, windowHidden: false, permission: "granted" })).toEqual({ toast: true, system: false });
    expect(notifyPlan({ enabled: true, windowHidden: true, permission: "default" })).toEqual({ toast: true, system: false });
    expect(notifyPlan({ enabled: true, windowHidden: true, permission: "denied" })).toEqual({ toast: true, system: false });
    expect(notifyPlan({ enabled: true, windowHidden: true, permission: "granted" })).toEqual({ toast: true, system: true });
  });

  it("the toast takes the event title, else the fallback; the list keeps the newest five", () => {
    expect(toastOf(1, { terminal_id: 3, kind: "osc9", title: " Bitti ", body: "x" }, "Terminal 3")).toMatchObject({ title: "Bitti", body: "x", terminalId: 3 });
    expect(toastOf(2, { terminal_id: 3, kind: "bell" }, "Terminal 3")).toMatchObject({ title: "Terminal 3", body: "" });
    let list: Toast[] = [];
    for (let id = 1; id <= 7; id++) list = pushToast(list, toastOf(id, { terminal_id: 1, kind: "bell" }, "T"));
    expect(list.map((item) => item.id)).toEqual([3, 4, 5, 6, 7]);
  });
});
